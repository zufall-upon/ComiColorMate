use crate::{browser::ReaderKind, scene, store::Store};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub color: bool,
    pub motion: bool,
}

impl Modes {
    fn encoded(self) -> &'static str {
        match (self.color, self.motion) {
            (false, false) => "00",
            (false, true) => "01",
            (true, false) => "10",
            (true, true) => "11",
        }
    }
    fn decode(value: &str) -> Option<Self> {
        match value.as_bytes() {
            [color @ (b'0' | b'1'), motion @ (b'0' | b'1')] => Some(Self {
                color: *color == b'1',
                motion: *motion == b'1',
            }),
            _ => None,
        }
    }
}

const DEFAULT_KEY: &str = "reading-modes/default";
/// Set once the on/off switches became global (v0.4.0).
const GLOBAL_SINCE: &str = "reading-modes/global-v2";

/// The tray's color and animation switches apply to every book. A book can
/// only opt out ("この作品では着色しない／アニメしない"), saved under
/// `reading-skip/…` beside its `reading-modes/…` key.
pub struct Profiles {
    defaults: Modes,
    /// What the open book opts out of (true = off for this book).
    skip: Modes,
    title: Option<(ReaderKind, String)>,
    key: Option<String>,
}

fn skip_key(key: &str) -> Option<String> {
    key.strip_prefix("reading-modes/").map(|rest| format!("reading-skip/{rest}"))
}

impl Profiles {
    pub fn new(defaults: Modes) -> Self {
        Self {
            defaults,
            skip: Modes { color: false, motion: false },
            title: None,
            key: None,
        }
    }

    /// The global switches. Before v0.4.0 the tray saved them per book, so new
    /// books fell back to an old default (often animation off). Once, turn
    /// animation on globally if any book had it on, and leave the old per-book
    /// switches behind.
    pub fn load_defaults(db: &Store) -> Result<Modes, String> {
        let mut modes = match db.setting(DEFAULT_KEY)?.as_deref().and_then(Modes::decode) {
            Some(value) => value,
            None => Modes {
                color: db.setting("color_enabled")?.as_deref() != Some("0"),
                motion: db.setting("qwen_motion_enabled")?.as_deref() == Some("1"),
            },
        };
        if db.setting(GLOBAL_SINCE)?.is_none() {
            for name in db.setting_names("reading-modes/")? {
                if name != DEFAULT_KEY && name != GLOBAL_SINCE {
                    if let Some(book) = db.setting(&name)?.as_deref().and_then(Modes::decode) {
                        modes.motion |= book.motion;
                        modes.color |= book.color;
                    }
                }
            }
            db.save_setting(DEFAULT_KEY, modes.encoded())?;
            db.save_setting(GLOBAL_SINCE, "1")?;
        }
        Ok(modes)
    }

    /// The global switches.
    pub fn defaults(&self) -> Modes {
        self.defaults
    }
    /// What the open book opts out of.
    pub fn skip(&self) -> Modes {
        self.skip
    }
    /// The switches in effect for the open book.
    pub fn effective(&self) -> Modes {
        Modes {
            color: self.defaults.color && !self.skip.color,
            motion: self.defaults.motion && !self.skip.motion,
        }
    }

    /// Follows the reader's title; returns the modes in effect when the book changed.
    pub fn select(
        &mut self,
        db: &Store,
        kind: ReaderKind,
        title: &str,
    ) -> Result<Option<Modes>, String> {
        if self
            .title
            .as_ref()
            .is_some_and(|(k, t)| *k == kind && t == title)
        {
            return Ok(None);
        }
        let key = profile_key(kind, title);
        if key.is_none() && self.title.as_ref().is_some_and(|(k, _)| *k == kind) {
            // The caption does not name the book (e.g. a bare "NeeView 42.5"):
            // keep what the reader is using.
            self.title = Some((kind, title.to_owned()));
            return Ok(None);
        }
        let changed = self.title.is_none() || key != self.key;
        if changed {
            self.skip = match key.as_deref().and_then(skip_key) {
                Some(k) => db.setting(&k)?.as_deref().and_then(Modes::decode),
                None => None,
            }
            .unwrap_or(Modes { color: false, motion: false });
        }
        self.key = key;
        self.title = Some((kind, title.to_owned()));
        Ok(changed.then(|| self.effective()))
    }

    /// The open book's reading-modes key, or None outside a named book.
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }

    /// The tray's switches, for every book.
    pub fn save(&mut self, db: &Store, modes: Modes) -> Result<(), String> {
        db.save_setting(DEFAULT_KEY, modes.encoded())?;
        self.defaults = modes;
        Ok(())
    }

    /// The open book's opt-outs. Without a named book there is nothing to save.
    pub fn save_skip(&mut self, db: &Store, skip: Modes) -> Result<(), String> {
        let Some(key) = self.key.as_deref().and_then(skip_key) else {
            return Err(crate::i18n::tr("作品が分からないので、この作品だけの設定は保存できません").into());
        };
        if skip.color || skip.motion {
            db.save_setting(&key, skip.encoded())?;
        } else {
            db.delete_setting(&key)?;
        }
        self.skip = skip;
        Ok(())
    }
}

fn page_counter(text: &str) -> bool {
    let s: String = text
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from(b'0' + (c as u32 - '０' as u32) as u8),
            '／' => '/',
            _ => c.to_ascii_lowercase(),
        })
        .collect();
    let digits = |s: &str| !s.trim().is_empty() && s.trim().bytes().all(|b| b.is_ascii_digit());
    let numbered = |s: &str| {
        digits(s)
            || ["/", " of "].iter().any(|sep| {
                s.split_once(sep)
                    .is_some_and(|(a, b)| digits(a) && digits(b))
            })
    };
    let s = s.trim();
    s.split_once('/')
        .is_some_and(|(a, b)| digits(a) && digits(b))
        || ["page ", "p.", "p "]
            .iter()
            .any(|prefix| s.strip_prefix(prefix).is_some_and(numbered))
        || ["ページ目", "ページ", "頁"].iter().any(|end| {
            s.strip_suffix(end)
                .is_some_and(|n| numbered(n.strip_prefix('第').unwrap_or(n)))
        })
}

fn reader_title_component(text: &str) -> String {
    let mut part = String::new();
    let mut chars = text.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        let close = match ch {
            '(' => ')',
            '（' => '）',
            '[' => ']',
            '【' => '】',
            _ => {
                part.push(ch);
                continue;
            }
        };
        let start = offset + ch.len_utf8();
        if let Some(end) = text[start..].find(close) {
            if page_counter(&text[start..start + end]) {
                while chars.next_if(|(i, _)| *i <= start + end).is_some() {}
                continue;
            }
        }
        part.push(ch);
    }
    let part = part.trim();
    if page_counter(part) {
        return String::new();
    }
    // A reader may append a counter without a separator, e.g. "Book Page 2 of 8".
    for (i, _) in part.match_indices(' ') {
        if page_counter(&part[i + 1..]) {
            return part[..i].trim().to_owned();
        }
    }
    part.to_owned()
}

/// "NeeView" or "NeeView 42.5": the caption names the program, not a book.
fn is_reader_name(part: &str) -> bool {
    let Some(rest) = part.get(..7).filter(|p| p.eq_ignore_ascii_case("NeeView")).map(|_| &part[7..]) else {
        return false;
    };
    rest.trim().chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn profile_key(kind: ReaderKind, title: &str) -> Option<String> {
    let family = if kind == ReaderKind::NeeView {
        "book"
    } else if kind.is_browser() {
        "web"
    } else {
        "window"
    };
    if kind == ReaderKind::NeeView {
        if let Some(book) = scene::book_from_window_title(title) {
            return Some(format!("reading-modes/{family}/{book}"));
        }
    }
    let text = title
        .replace(" — ", " - ")
        .replace(" – ", " - ")
        .replace(" | ", " - ")
        .replace('｜', " - ");
    let parts: Vec<_> = text
        .split(" - ")
        .map(reader_title_component)
        .filter(|part| {
            !part.is_empty()
                && !(kind.is_browser()
                    && matches!(
                        part.as_str(),
                        "Mozilla Firefox" | "Firefox" | "Google Chrome" | "Microsoft Edge"
                    ))
                && !(kind == ReaderKind::NeeView && is_reader_name(part))
        })
        .collect();
    (!parts.is_empty()).then(|| format!("reading-modes/{family}/{}", parts.join(" - ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn page_numbers_change_without_merging_episodes_or_volumes() {
        let key = |name| profile_key(ReaderKind::Firefox, name);
        assert_eq!(
            key("花屋 第2話（２／３０） - ヤンマガ — Mozilla Firefox"),
            key("花屋 第2話 - Page 3 of 30 - ヤンマガ - Google Chrome")
        );
        assert_eq!(key("花屋 [1 / 10]"), key("花屋 5ページ目"));
        assert_ne!(key("花屋 第2話"), key("花屋 第3話"));
        assert_ne!(key("花屋 2026"), key("花屋 2025"));
        assert_eq!(
            profile_key(ReaderKind::NeeView, "花屋.zip (4 / 172) - 004.jpg"),
            profile_key(ReaderKind::NeeView, "花屋.zip (5 / 172) - 005.jpg")
        );
    }

    #[test]
    fn an_unnamed_reader_window_keeps_the_current_modes() {
        assert_eq!(profile_key(ReaderKind::NeeView, "NeeView 42.5"), None);
        assert_eq!(profile_key(ReaderKind::NeeView, "NeeView"), None);
        assert!(profile_key(ReaderKind::NeeView, "NeeViewer Club").is_some());
        let db = Store::open(Path::new(":memory:")).unwrap();
        let on = Modes { color: true, motion: true };
        let mut profiles = Profiles::new(on);
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "花屋.zip (1 / 9)").unwrap(), Some(on));
        profiles.save_skip(&db, Modes { color: true, motion: false }).unwrap();
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "NeeView 42.5").unwrap(), None);
        assert_eq!(profiles.select(&db, ReaderKind::NeeView, "花屋.zip (2 / 9)").unwrap(), None);
        assert_eq!(profiles.effective(), Modes { color: false, motion: true });
    }

    #[test]
    fn the_tray_switches_every_book_and_books_only_opt_out() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        let on = Modes { color: true, motion: true };
        let mut profiles = Profiles::new(Profiles::load_defaults(&db).unwrap());
        profiles.save(&db, on).unwrap();
        assert_eq!(profiles.select(&db, ReaderKind::Firefox, "A (1/5)").unwrap(), Some(on));
        profiles.save_skip(&db, Modes { color: false, motion: true }).unwrap();
        assert_eq!(profiles.effective(), Modes { color: true, motion: false });
        // A new book follows the tray.
        assert_eq!(profiles.select(&db, ReaderKind::Firefox, "B").unwrap(), Some(on));
        // Turning animation off in the tray turns it off everywhere.
        profiles.save(&db, Modes { color: true, motion: false }).unwrap();
        let mut restart = Profiles::new(Profiles::load_defaults(&db).unwrap());
        assert_eq!(restart.select(&db, ReaderKind::Firefox, "C").unwrap(), Some(Modes { color: true, motion: false }));
        restart.save(&db, on).unwrap();
        assert_eq!(restart.select(&db, ReaderKind::Firefox, "A (4/5)").unwrap(), Some(Modes { color: true, motion: false }));
    }

    #[test]
    fn old_per_book_switches_turn_animation_on_once() {
        let db = Store::open(Path::new(":memory:")).unwrap();
        db.save_setting("qwen_motion_enabled", "0").unwrap();
        db.save_setting("reading-modes/book/x.zip", "11").unwrap();
        let modes = Profiles::load_defaults(&db).unwrap();
        assert!(modes.motion && modes.color);
        let mut profiles = Profiles::new(modes);
        profiles.save(&db, Modes { color: true, motion: false }).unwrap();
        assert!(!Profiles::load_defaults(&db).unwrap().motion);
    }
}
