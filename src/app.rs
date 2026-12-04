use crate::{
    jobs::{Job, Worker, WorkerEvent},
    layout::Area,
    scene,
    window::{Frame, Platform, View},
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ONE: Duration = Duration::from_secs(1);
// A NeeView turn often yields a transition frame before the final spread.
// Starting CPU inference on that frame delays even an already cached spread.
const SETTLE: Duration = Duration::from_millis(240);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeTime {
    Standard,
    Fast,
}

impl FadeTime {
    pub const ALL: [Self; 2] = [Self::Standard, Self::Fast];

    fn millis(self) -> u64 {
        match self {
            Self::Standard => 375,
            Self::Fast => 188,
        }
    }

    fn from_setting(saved: Option<&str>) -> Self {
        let ms = saved.and_then(|s| s.parse::<u64>().ok());
        Self::ALL
            .into_iter()
            .find(|f| Some(f.millis()) == ms)
            .unwrap_or(Self::Standard)
    }

    pub fn label(self) -> String {
        format!("0.{:03}秒", self.millis())
    }
}

pub const STRENGTHS: [u8; 3] = [45, 80, 100];
struct Candidate {
    frame: Option<Frame>,
    observed: Instant,
    area: Area,
    scene: scene::Scene,
}
struct Reader {
    settings: crate::store::Store,
    platform: Platform,
    worker: Worker,
    enabled: bool,
    view: Option<View>,
    book: String,
    identity_check: Instant,
    session_tag: String,
    scope_title: String,
    candidate: Option<Candidate>,
    generation: u64,
    fade_started: Option<Instant>,
    reference_fade: Option<Instant>,
    log: PathBuf,
    next_capture: Instant,
    last_err: Option<(String, Instant)>,
}
impl Reader {
    fn invalidate(&mut self, reason: &str) {
        if self.candidate.is_some() {
            crate::record(
                &self.log,
                &format!("hide gen={} reason={reason}", self.generation),
            );
        }
        self.generation = self.generation.wrapping_add(1);
        self.platform.hide();
        self.fade_started = None;
        self.reference_fade = None;
        self.platform.status(if self.enabled {
            "待機中（ページを確認中）"
        } else {
            "自動着色はオフ"
        });
        self.candidate = None;
        self.worker.discard_unseen(self.generation);
    }
    fn error(&mut self, msg: String, now: Instant) {
        if self.last_err.as_ref().is_some_and(|(last, at)| {
            *last == msg && now.duration_since(*at) < Duration::from_secs(120)
        }) {
            return;
        }
        crate::record(&self.log, &msg);
        self.platform.status(&format!("エラー：{msg}"));
        self.platform.notify(&msg);
        self.last_err = Some((msg, now));
    }
    fn select_book(&mut self, v: &View, now: Instant) {
        let title_scope = scene::book_from_window_title(&v.title);
        let identity = if v.kind.is_browser() {
            Some(crate::browser::cache_scope(&v.title))
        } else if v.kind == crate::browser::ReaderKind::NeeView {
            scene::neeview_book(v.pid).filter(|key| {
                title_scope
                    .as_deref()
                    .is_none_or(|title| scene::matches_book_title(key, title))
            })
        } else {
            None
        };
        let title_changed = self.scope_title != v.title;
        self.scope_title = v.title.clone();
        let mut key = identity.or(title_scope).unwrap_or_else(|| {
            // Unknown windows can only share reference colors within their own title/session.
            // A changed browser tab/archive must not inherit another volume's palette.
            format!(
                "session:{}:{}:{}:{}",
                self.session_tag, v.pid, v.hwnd, v.title
            )
        });
        if key.is_empty() {
            key = self.session_tag.clone();
        }
        if key != self.book {
            self.invalidate("book");
            if self.view.is_some() {
                // A hook can arrive after the window has stopped delivering new frames.
                self.platform.suspend_capture();
            }
            self.next_capture = now;
            self.book = key;
        } else if title_changed {
            // The caption can precede the new pixels. Drop buffered frames and
            // the old layer before accepting another result for the new page.
            if v.kind != crate::browser::ReaderKind::Other {
                self.invalidate("page title");
                self.platform.restart_page_capture();
            }
            self.next_capture = now;
        }
        self.identity_check = now;
    }
    fn track(&mut self, now: Instant) {
        let target = if self.enabled {
            self.platform.view()
        } else {
            None
        };
        let Some(v) = target else {
            if let Some(previous) = self.view.take() {
                let reason = if self.enabled {
                    self.platform.tracking_stop_reason(&previous)
                } else {
                    "disabled".into()
                };
                self.invalidate(&reason);
                self.platform.status(if self.enabled {
                    "待機中（リーダーを前面に）"
                } else {
                    "自動着色はオフ"
                });
                self.platform.suspend_capture();
            }
            return;
        };
        let geom_change = self.view.as_ref().is_none_or(|p| {
            p.pid != v.pid
                || p.hwnd != v.hwnd
                || (p.x, p.y, p.width, p.height) != (v.x, v.y, v.width, v.height)
        });
        if geom_change {
            self.invalidate("geometry");
            crate::record(
                &self.log,
                &format!(
                    "target hwnd={:#x} pid={} reader={:?} client=({}, {}) {}x{}",
                    v.hwnd, v.pid, v.kind, v.x, v.y, v.width, v.height
                ),
            );
            self.platform.suspend_capture();
            self.next_capture = now;
        }
        if geom_change
            || self.scope_title != v.title
            || now.duration_since(self.identity_check) >= ONE
        {
            self.select_book(&v, now);
        }
        self.view = Some(v.clone());
        if now >= self.next_capture {
            self.next_capture = now
                + Duration::from_millis(
                    if self.candidate.as_ref().is_some_and(|c| c.frame.is_none()) {
                        155
                    } else {
                        55
                    },
                );
            match self.platform.poll_frame(&v) {
                Ok(Some(original)) => {
                    let (area, image) = crate::browser::paper(&v, original);
                    if let Some(info) = scene::inspect(image.width, image.height, &image.rgb) {
                        let changed = self
                            .candidate
                            .as_ref()
                            .is_none_or(|c| c.area != area || !c.scene.same_view(&info));
                        if changed {
                            self.invalidate("frame");
                            if info.blank {
                                self.platform.status("待機中（白紙）");
                            }
                            crate::record(
                                &self.log,
                                &format!(
                                    "capture={} gen={} area={area:?} key={} blank={} color=L{} R{}",
                                    self.platform.capture_name(),
                                    self.generation,
                                    info.key,
                                    info.blank,
                                    info.left_color as u8,
                                    info.right_color as u8
                                ),
                            );
                            self.candidate = Some(Candidate {
                                frame: Some(image),
                                observed: now,
                                area,
                                scene: info,
                            });
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    self.invalidate("capture error");
                    self.next_capture = now + Duration::from_millis(800);
                    self.error(e, now);
                }
            }
        }
        self.platform.keep_above(&v);
        if let Some(c) = self.candidate.as_mut() {
            if now.duration_since(c.observed) >= SETTLE {
                if let Some(frame) = c.frame.take() {
                    if !c.scene.blank {
                        crate::record(&self.log, &format!("submit gen={}", self.generation));
                        let choice = self.platform.device().clone();
                        self.platform
                            .status(&format!("ページ処理中（{}）", choice.name));
                        self.worker.submit(Job {
                            model: self.platform.model(),
                            sana: self.platform.sana_options(),
                            device: choice.key,
                            generation: self.generation,
                            book: self.book.clone(),
                            frame,
                            scene: c.scene.clone(),
                        });
                    }
                }
            }
        }
        if let Some(started) = self.fade_started {
            let elapsed = started.elapsed();
            let duration = Duration::from_millis(self.platform.fade_time().millis());
            let progress = (elapsed.as_secs_f64() / duration.as_secs_f64()).min(1.0);
            let maximum = (u16::from(self.platform.strength()) * 255 + 50) / 100;
            let alpha = (f64::from(maximum) * progress) as u8;
            match self.platform.set_opacity(alpha) {
                Ok(()) if elapsed >= duration => {
                    self.fade_started = None;
                    crate::record(
                        &self.log,
                        &format!(
                            "fade gen={} alpha={alpha} elapsed={}ms target={}ms",
                            self.generation,
                            elapsed.as_millis(),
                            duration.as_millis()
                        ),
                    );
                }
                Ok(()) => {}
                Err(e) => {
                    self.invalidate("fade error");
                    self.error(e, now);
                }
            }
        }
        if let Some(start) = self.reference_fade {
            let remaining = 1.0 - start.elapsed().as_secs_f64() / 0.28;
            if remaining <= 0.0 {
                self.platform.hide();
                self.reference_fade = None;
            } else {
                let _ = self.platform.set_opacity((208.0 * remaining) as u8);
            }
        }
        while let Ok(event) = self.worker.completed.try_recv() {
            let done = match event {
                WorkerEvent::Reference { generation, active } => {
                    if generation == self.generation {
                        if active {
                            self.reference_fade = None;
                            match self.platform.show_reference_border(&v) {
                                Ok(()) => self.platform.status("カラー原稿の配色を取り込み中"),
                                Err(e) => crate::record(&self.log, &e),
                            }
                        } else {
                            self.reference_fade = Some(Instant::now());
                        }
                    }
                    continue;
                }
                WorkerEvent::Finished(done) => done,
            };
            if done.generation != self.generation {
                crate::record(
                    &self.log,
                    &format!("stale gen={} current={}", done.generation, self.generation),
                );
                continue;
            }
            match done.image {
                Ok(Some(image)) => {
                    if let Some(c) = &self.candidate {
                        match self.platform.present_region(&v, c.area.x, c.area.y, &image) {
                            Ok(()) => {
                                self.reference_fade = None;
                                self.fade_started = Some(Instant::now());
                                self.platform.status(&done.status);
                                crate::record(
                                    &self.log,
                                    &format!(
                                        "present gen={} alpha=0 elapsed={}ms",
                                        self.generation,
                                        c.observed.elapsed().as_millis()
                                    ),
                                );
                            }
                            Err(e) => self.error(e, now),
                        }
                    }
                }
                Ok(None) => self.platform.status(&done.status),
                Err(e) => {
                    self.reference_fade = None;
                    self.platform.hide();
                    self.error(e, now);
                }
            }
        }
    }
    fn run(&mut self) {
        loop {
            let events = self.platform.poll(self.enabled);
            if events.quit {
                break;
            }
            if events.menu_closed {
                self.invalidate("tray menu");
                self.platform.suspend_capture();
                self.next_capture = Instant::now();
            }
            if let Some(choice) = events.device {
                if self.platform.device().key != choice.key {
                    match self.settings.save_setting("device", &choice.key) {
                        Ok(()) => {
                            self.platform.select_device(&choice.key);
                            self.invalidate("device");
                            self.platform.suspend_capture();
                            self.next_capture = Instant::now();
                            crate::record(
                                &self.log,
                                &format!("推論デバイスを選択: {}", choice.name),
                            );
                        }
                        Err(e) => self.error(e, Instant::now()),
                    }
                }
            }
            if let Some(model) = events.model {
                if model != self.platform.model() {
                    match self.settings.save_setting("model", model.id()) {
                        Ok(()) => {
                            self.platform.select_model(model);
                            self.invalidate("model");
                            self.platform.suspend_capture();
                            self.next_capture = Instant::now();
                            crate::record(
                                &self.log,
                                &format!("着色モデルを選択: {}", model.name()),
                            );
                        }
                        Err(e) => self.error(e, Instant::now()),
                    }
                }
            }
            if let Some(fade) = events.fade.filter(|f| *f != self.platform.fade_time()) {
                match self
                    .settings
                    .save_setting("fade_ms", &fade.millis().to_string())
                {
                    Ok(()) => {
                        self.platform.set_fade_time(fade);
                        crate::record(&self.log, &format!("フェード時間を選択 {}", fade.label()));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if let Some(strength) = events.strength {
                match self
                    .settings
                    .save_setting("strength_percent", &strength.to_string())
                {
                    Ok(()) => {
                        self.platform.set_strength(strength);
                        crate::record(&self.log, &format!("着色の濃さ {strength}%"));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if let Some((field, id)) = events.sana_option {
                let mut options = self.platform.sana_options();
                options.0[field] = id;
                match self.settings.save_setting("sana_options", &options.key()) {
                    Ok(()) => {
                        self.platform.set_sana_options(options);
                        if self.platform.model() == crate::engine::Model::Sana
                            && !events.menu_closed
                        {
                            self.invalidate("Sana options");
                            self.next_capture = Instant::now();
                        }
                        crate::record(&self.log, &format!("Sana 設定 {}", options.key()));
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.toggle_web {
                let on = !self.platform.web();
                match self
                    .settings
                    .save_setting("web", if on { "1" } else { "0" })
                {
                    Ok(()) => {
                        self.platform.set_web(on);
                        self.invalidate("browser mode");
                        self.platform.suspend_capture();
                        self.next_capture = Instant::now();
                    }
                    Err(e) => self.error(e, Instant::now()),
                }
            }
            if events.toggle {
                self.enabled = !self.enabled;
                self.invalidate("toggle");
                self.platform.notify(if self.enabled {
                    "自動着色を再開しました"
                } else {
                    "自動着色を一時停止しました"
                });
            }
            if events.generic {
                self.platform.select_foreground();
                self.enabled = true;
                self.invalidate("manual target");
                self.next_capture = Instant::now();
            }
            self.track(Instant::now());
            std::thread::sleep(Duration::from_millis(
                if self.fade_started.is_some() || self.reference_fade.is_some() {
                    15
                } else if self.view.is_some() {
                    35
                } else {
                    180
                },
            ));
        }
        self.platform.hide();
    }
}
pub fn run(data: &Path, runtime: PathBuf) -> Result<(), String> {
    let compare_display = std::env::args().any(|a| a == "--verify-display");
    let settings = crate::store::Store::open(&data.join("ComiColorMate.sqlite3"))?;
    let key = settings
        .setting("device")?
        .unwrap_or_else(|| crate::gpu::AUTO.into());
    let selected = settings.setting("model")?;
    let has_sana = crate::engine::sana::installed(&runtime);
    let has_int8 = crate::engine::Model::int8_file(&runtime).is_file();
    let model = crate::engine::Model::ALL
        .into_iter()
        .find(|m| {
            Some(m.id()) == selected.as_deref()
                && (*m != crate::engine::Model::Int8 || has_int8)
                && (*m != crate::engine::Model::Sana || has_sana)
        })
        .unwrap_or(crate::engine::Model::ColorUnet);
    let web = settings.setting("web")?.as_deref() != Some("0");
    let fade = FadeTime::from_setting(settings.setting("fade_ms")?.as_deref());
    let strength = settings
        .setting("strength_percent")?
        .and_then(|v| v.parse().ok())
        .filter(|v| STRENGTHS.contains(v))
        .unwrap_or(45);
    let sana = settings
        .setting("sana_options")?
        .and_then(|v| crate::engine::sana::Options::parse(&v))
        .unwrap_or_default();
    let platform = Platform::new(
        compare_display,
        &key,
        model,
        has_int8,
        web,
        fade,
        strength,
        has_sana,
        sana,
    )?;
    let log = data.join("ComiColorMate.log");
    crate::record(
        &log,
        &format!(
            "起動 / 推論設定: {} / {} / フェード {} / 濃さ {strength}%",
            platform.device().name,
            model.name(),
            fade.label()
        ),
    );
    let worker = Worker::start(runtime, data.join("ComiColorMate.sqlite3"), log.clone())?;
    let now = Instant::now();
    let session_tag = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    );
    let mut app = Reader {
        settings,
        platform,
        worker,
        enabled: true,
        view: None,
        book: String::new(),
        identity_check: now,
        session_tag,
        scope_title: String::new(),
        candidate: None,
        generation: 0,
        fade_started: None,
        reference_fade: None,
        log,
        next_capture: now,
        last_err: None,
    };
    app.platform
        .notify("NeeViewや対応ブラウザを前面にすると白黒ページを着色します。");
    app.run();
    Ok(())
}
