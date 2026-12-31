//! The bridge against a stand-in ComfyUI on this PC.
use super::*;
use std::net::TcpListener;
use std::sync::Mutex;

/// ComfyUI 0.50's replies, shortened.
const LACKS_NODE: &str = r#"{"error":{"type":"missing_node_type","message":"Node 'FrameInterpolate' not found. The custom node may not be installed.","details":"Node ID '#64'","extra_info":{"node_id":"64","class_type":"FrameInterpolate","node_title":"FrameInterpolate"}},"node_errors":{}}"#;
const LACKS_MODEL: &str = r#"{"error":{"type":"prompt_outputs_failed_validation","message":"Prompt outputs failed validation","details":"","extra_info":{}},"node_errors":{"63":{"errors":[{"type":"value_not_in_list","message":"Value not in list","details":"model_name: 'rife_v4.26.safetensors' not in []","extra_info":{"input_name":"model_name","input_config":["COMBO",{"options":[]}],"received_value":"rife_v4.26.safetensors"}}],"dependent_outputs":["17"],"class_type":"FrameInterpolationModelLoader"}}}"#;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Done,
    /// The job stays running for good.
    Running,
    /// Done at the tenth look.
    Late,
    /// Behind others for the first three looks at the queue, then done.
    Behind,
    /// Behind others for good.
    Pending,
    Fails,
    /// The workflow is refused: an interpolation model is not there.
    Lacks,
    /// Like the real one: an interrupted job goes on to the end of its step (two
    /// more looks at the queue), and the models leave the card a little after /free.
    Slow,
}

/// The part waits behind another client's.
const PENDING: &[u8] = br#"{"queue_running":[[1,"other",{}]],"queue_pending":[[2,"job-1",{}]]}"#;

struct Fake {
    address: String,
    /// (request line, body) of every request.
    seen: Arc<Mutex<Vec<(String, Vec<u8>)>>>,
}

impl Fake {
    fn start(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let seen: Arc<Mutex<Vec<(String, Vec<u8>)>>> = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                reader.read_line(&mut first).unwrap();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line.trim().is_empty() {
                        break;
                    }
                    if let Some(n) = line.strip_prefix("Content-Length: ") {
                        length = n.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let request = first.rsplit_once(' ').unwrap().0.to_owned();
                log.lock().unwrap().push((request.clone(), body));
                let reply = match mode {
                    Mode::Slow => Self::slow(&log.lock().unwrap()),
                    Mode::Late if request == "GET /history/job-1" && log.lock().unwrap().iter().filter(|r| r.0 == request).count() < 10 => Some(b"{}".to_vec()),
                    Mode::Pending if request == "GET /queue" => Some(PENDING.to_vec()),
                    Mode::Behind => {
                        let looks = log.lock().unwrap().iter().filter(|r| r.0 == "GET /queue").count();
                        match request.as_str() {
                            "GET /queue" if looks <= 3 => Some(PENDING.to_vec()),
                            "GET /history/job-1" if looks <= 3 => Some(b"{}".to_vec()),
                            _ => None,
                        }
                    }
                    _ => None,
                }.unwrap_or_else(|| Self::reply(&request, mode));
                let status = if mode == Mode::Lacks && request == "POST /prompt" { "400 Bad Request" } else { "200 OK" };
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", reply.len());
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&reply).unwrap();
            }
        });
        Self { address, seen }
    }

    /// Mode::Slow's answer to the last request seen, where it differs.
    fn slow(seen: &[(String, Vec<u8>)]) -> Option<Vec<u8>> {
        let request = seen.last()?.0.as_str();
        // This request's number among its like since `first` was asked.
        let since = |first: &str| seen.iter().position(|r| r.0 == first).map_or(0, |i| seen[i..].iter().filter(|r| r.0 == request).count());
        match request {
            "GET /queue" if since("POST /interrupt") > 2 => Some(br#"{"queue_running":[],"queue_pending":[]}"#.to_vec()),
            "GET /system_stats" => {
                let used: u64 = if since("POST /free") > 2 { 300 << 20 } else { 13 << 30 };
                Some(format!(r#"{{"system":{{}},"devices":[{{"name":"Test GPU","vram_total":{},"vram_free":{},"torch_vram_total":{used},"torch_vram_free":0}}]}}"#, 16u64 << 30, (16u64 << 30) - used).into_bytes())
            }
            _ => None,
        }
    }

    fn reply(request: &str, mode: Mode) -> Vec<u8> {
        let text = |t: &str| t.as_bytes().to_vec();
        match request {
            "GET /system_stats" => text(r#"{"system":{"comfyui_version":"0.9.9"},"devices":[{"name":"Test GPU"}]}"#),
            "POST /upload/image" => text(r#"{"name":"k.png","subfolder":"ccm","type":"temp"}"#),
            "POST /prompt" if mode == Mode::Lacks => text(LACKS_MODEL),
            "POST /prompt" => text(r#"{"prompt_id":"job-1","number":1}"#),
            "GET /history/job-1" => match mode {
                Mode::Running | Mode::Pending | Mode::Lacks | Mode::Slow => text("{}"),
                Mode::Fails => text(r#"{"job-1":{"outputs":{},"status":{"status_str":"error","completed":false,"messages":[["execution_start",{}],["execution_error",{"exception_message":"out of memory\n"}]]}}}"#),
                Mode::Done | Mode::Late | Mode::Behind => {
                    // An input picture listed by another node must not be taken for a frame.
                    let frames: Vec<String> = (0..9).map(|i| format!(r#"{{"filename":"f {i}.png","subfolder":"","type":"temp"}}"#)).collect();
                    text(&format!(r#"{{"job-1":{{"outputs":{{"1":{{"images":[{{"filename":"in.png","subfolder":"","type":"input"}}]}},"17":{{"images":[{}]}}}},"status":{{"status_str":"success","completed":true,"messages":[]}}}}}}"#, frames.join(",")))
                }
            },
            "GET /queue" => text(r#"{"queue_running":[[1,"job-1",{}]],"queue_pending":[]}"#),
            r if r.starts_with("GET /view?filename=f%20") => {
                let value: u8 = r["GET /view?filename=f%20".len()..].split('.').next().unwrap().parse().unwrap();
                let mut bytes = std::io::Cursor::new(Vec::new());
                image::RgbImage::from_pixel(48, 32, image::Rgb([value * 20; 3])).write_to(&mut bytes, image::ImageOutputFormat::Png).unwrap();
                bytes.into_inner()
            }
            _ => Vec::new(),
        }
    }

    fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|r| r.0.clone()).collect()
    }
}

/// A folder of its own with one part's draft GIF (red channel = frame number
/// x 30) and clean picture.
struct Parts(PathBuf);

impl Parts {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("ccm-comfy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Exact colours and 8 equal delays (0.64 s), so each time names one frame.
        let frames: Vec<Vec<u8>> = (0..8u8).map(|i| [i * 30, 0, 200].repeat(64 * 64)).collect();
        draft_gif::write(&dir.join("part0.gif"), 64, 64, &frames, 8).unwrap();
        image::RgbImage::from_pixel(64, 64, image::Rgb([9, 250, 9])).save(dir.join("part0.png")).unwrap();
        Self(dir)
    }
    fn batch(&self, count: usize) -> Vec<String> {
        let path = |f: &str| self.0.join(f).display().to_string();
        let mut lines = vec![format!("BATCH\t{count}")];
        for i in 0..count {
            lines.push(format!("{}\t{}\t{}\t{}", path("part0.gif"), path("part0.png"), path(&format!("part{i}-ai")), path("x.ckpt")));
        }
        lines
    }
}

impl Drop for Parts {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn bridge(args: &[&str], lines: Vec<String>) -> String {
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    let mut out = Vec::new();
    run(&Options::parse(&args), lines.into_iter(), &AtomicBool::new(false), &mut out);
    String::from_utf8(out).unwrap()
}

/// Those without the HIGH model, kept as replacement files.
const LOW_ONLY: [&str; 2] = [include_str!("../docs/comfyui/workflow_low_only.json"), include_str!("../docs/comfyui/workflow_hq_low_only.json")];

#[test]
fn addresses() {
    for (typed, meant) in [("127.0.0.1:8188", "127.0.0.1:8188"), (" http://localhost/ ", "localhost:8188"), ("my-server:18188", "my-server:18188"), ("[::1]:9", "[::1]:9")] {
        assert_eq!(parse_address(typed).as_deref(), Some(meant));
    }
    for typed in ["", "https://host:1", "host:0", "host:70000", "host/path", "a b", "user@host", "[x]:1", ":80", "::1"] {
        assert_eq!(parse_address(typed), None, "{typed}");
    }
}

#[test]
fn an_empty_address_field_means_this_pc() {
    assert_eq!(kept_address("  ").as_deref(), Some(""));
    assert_eq!(connect_address(""), DEFAULT_ADDRESS);
    assert_eq!(kept_address("192.168.1.20").as_deref(), Some("192.168.1.20:8188"));
    assert_eq!(connect_address("192.168.1.20:8188"), "192.168.1.20:8188");
    assert_eq!(kept_address("a b"), None);
}

#[test]
fn the_built_in_and_the_kept_workflows_take_every_value_and_point_only_at_their_own_nodes() {
    for (built_in, count, pixels) in [(WORKFLOW, 5, 352 * 288), (WORKFLOW_HQ, 5, 432 * 352), (LOW_ONLY[0], 5, 352 * 288), (LOW_ONLY[1], 5, 432 * 352)] {
        let mut workflow = Json::parse(built_in).unwrap();
        assert_eq!(key_count(&workflow), Ok(count));
        assert_eq!(asked_pixels(&workflow), Some(pixels));
        let images: Vec<String> = (0..count).map(|k| format!("ccm/{k}.png [temp]")).collect();
        assert_eq!(fill(&mut workflow, &images, (272, 384), Some(7)).unwrap(), "17");
        fill_prompts(&mut workflow, false, &Words::default(), 0, true);
        let Json::Map(nodes) = &workflow else { panic!() };
        for (id, node) in nodes {
            let Some(Json::Map(inputs)) = node.get("inputs") else { panic!("{id}") };
            for (name, value) in inputs {
                if let Some([link, _]) = value.list() {
                    assert!(workflow.get(link.text().unwrap()).is_some(), "{id}.{name}");
                }
            }
        }
        let input = |id: &str, name: &str| workflow.get(id).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
        assert_eq!(input(&format!("{}", 99 + count), "image"), Json::Text(format!("ccm/{}.png [temp]", count - 1)));
        assert_eq!(input("9", "width"), Json::Number("272".into()));
        assert_eq!(input("9", "height"), Json::Number("384".into()));
        assert_eq!(input("12", "noise_seed"), Json::Number("7".into()));
        assert_eq!(input("7", "text"), Json::Text(PROMPT.trim().into()));
        assert_eq!(input("8", "text"), Json::Text(PROMPT_NO_FACE.into()));
        assert_eq!(Json::parse(&workflow.to_string()).unwrap(), workflow);
    }
}

/// The model moves about as far from one frame to the next however many are asked:
/// with 57 or 65 over the same loop, people moved as if played twice as fast.
#[test]
fn every_workflow_plays_at_the_same_calm_speed() {
    for workflow in [WORKFLOW, WORKFLOW_HQ, LOW_ONLY[0], LOW_ONLY[1]] {
        let workflow = Json::parse(workflow).unwrap();
        let node = |id: &str| workflow.get(id).unwrap().get("inputs").unwrap();
        assert_eq!(node("9").get("length"), Some(&Json::Number("29".into())));
        // The frames shown are the ones made: none put in between.
        assert_eq!(node("17").get("images").unwrap().list().unwrap()[0].text(), Some("14"));
        assert_eq!(workflow.get("14").unwrap().get("class_type").and_then(Json::text), Some("VAEDecode"));
    }
}

/// The higher quality differs in the size and the steps only: models, words,
/// keys and frames are the usual one's.
#[test]
fn the_higher_quality_is_the_usual_recipe_larger_and_in_more_steps() {
    let (Some(Json::Map(usual)), Some(hq)) = (Json::parse(WORKFLOW), Json::parse(WORKFLOW_HQ)) else { panic!() };
    for (id, node) in &usual {
        let Some(Json::Map(inputs)) = node.get("inputs") else { panic!("{id}") };
        for (name, value) in inputs {
            if !["width", "height", "steps", "start_at_step", "end_at_step"].contains(&name.as_str()) {
                assert_eq!(hq.get(id).unwrap().get("inputs").unwrap().get(name), Some(value), "{id}.{name}");
            }
        }
    }
}

#[test]
fn the_higher_qualitys_sizes_follow_its_workflow() {
    // 432x352 asked: 1.5 times the pixels, each shape kept.
    assert_eq!(scaled((384, 272), 432 * 352), (464, 336));
    assert_eq!(scaled((272, 384), 432 * 352), (336, 464));
    assert_eq!(scaled((320, 320), 432 * 352), (384, 384));
    assert_eq!(scaled((384, 272), 352 * 288), (384, 272));
}

#[test]
fn the_higher_quality_sends_its_pictures_at_its_size() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("hq");
    let out = bridge(&[&fake.address, HQ], parts.batch(1));
    assert_eq!(out, "PART 0 ok\nPROGRESS 1 1\nJOB ok\n");
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.iter().filter(|r| r.0 == "POST /upload/image").count(), 5);
    let prompt = seen.iter().find(|r| r.0 == "POST /prompt").unwrap();
    let sent = Json::parse(std::str::from_utf8(&prompt.1).unwrap()).unwrap();
    let input = |id: &str, name: &str| sent.get("prompt").unwrap().get(id).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
    assert_eq!(input("9", "width"), Json::Number("384".into()));
    assert_eq!(input("9", "length"), Json::Number("29".into()));
}

/// Left to the AI: the original twice, 49 frames, and the words made for the picture
/// (here without a tagger, so the calm ones); the strength and the general text are not used.
#[test]
fn what_is_left_to_the_ai_goes_without_a_draft() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("act");
    let data = parts.0.display().to_string();
    let mut batch = parts.batch(1);
    batch[1] += "\tnoface";
    let mut two = parts.batch(1);
    two[1] += "\tfaces=2";
    let own = Words { face: "Mine.".into(), no_face: String::new() };
    std::fs::write(parts.0.join("own.json"), own.encode(None)).unwrap();
    for (extra, lines, text) in [
        (vec![], parts.batch(1), crate::scene_words::words(|_| 0., 1, &[], None)),
        (vec![], batch, crate::scene_words::words(|_| 0., 0, &[], None)),
        (vec![WORDS.to_owned(), parts.0.join("own.json").display().to_string()], two, format!("Mine. {}", crate::scene_words::words(|_| 0., 2, &[], None))),
    ] {
        fake.seen.lock().unwrap().clear();
        let mut args = vec![fake.address.as_str(), HQ, ACT, &data, "--expression", "80"];
        args.extend(extra.iter().map(String::as_str));
        assert_eq!(bridge(&args, lines), "PART 0 ok\nPROGRESS 1 1\nJOB ok\n");
        let seen = fake.seen.lock().unwrap();
        let pictures: Vec<_> = seen.iter().filter(|r| r.0 == "POST /upload/image").collect();
        assert_eq!(pictures.len(), 2);
        let prompt = seen.iter().find(|r| r.0 == "POST /prompt").unwrap();
        let sent = Json::parse(std::str::from_utf8(&prompt.1).unwrap()).unwrap();
        let input = |id: &str, name: &str| sent.get("prompt").unwrap().get(id).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
        // Nothing seen in it: the short one.
        assert_eq!(input("9", "length"), Json::Number("33".into()));
        assert_eq!(input("9", "positions"), Json::Text("0,32".into()));
        // The text, read without padding, and the empty tokens behind it.
        assert_eq!(input("9", "positive").list().unwrap()[0].text(), Some("67"));
        assert_eq!(input("67", "conditioning_to").list().unwrap()[0].text(), Some("7"));
        assert_eq!(input("7", "text"), Json::Text(text));
    }
    // The texts before stay in the last request, linked to nothing.
    let seen = fake.seen.lock().unwrap();
    let sent = String::from_utf8_lossy(&seen.iter().find(|r| r.0 == "POST /prompt").unwrap().1).into_owned();
    assert!(sent.contains("ccm-recent-1") && !sent.contains("ccm-recent-2") && sent.contains("with no face in it"));
    let workflow = Json::parse(WORKFLOW_ACT).unwrap();
    assert_eq!((key_count(&workflow), asked_pixels(&workflow)), (Ok(2), Some(432 * 352)));
    assert!(inspect(WORKFLOW_ACT).is_ok_and(|t| t.words && t.seed));
}

#[test]
fn act_sends_each_parts_motion_even_without_the_tagger() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("act-motion");
    let history = recent_path(&parts.0);
    std::fs::create_dir_all(history.parent().unwrap()).unwrap();
    std::fs::write(history, r#"["The head slides straight up along the existing bar and travels fully back. The bar stays fixed."]"#).unwrap();
    let own = Words { face: "Mine.".into(), no_face: "Detail.".into() };
    let file = parts.0.join("own.json");
    std::fs::write(&file, own.encode(None)).unwrap();
    let mut lines = parts.batch(6);
    lines[1] += "\tfaces=2\tmotions=slide_bar:down-left~303,ice_bar:body:right~400";
    lines[6] += "\tmotions=close_up,slide_bar:down-right~400,hip_bob~400";
    lines[4] += "\tmotions=slide_bar:down-right~400,hip_bob~400@left,ice_bar~300@right";
    lines[5] += "\tfaces=2\tmotions=slide_bar:down-left~400,hip_bob~400@left,hip_bob~400@right";
    lines[2] += "\tnoface\tmotions=hip_bob";
    let result = bridge(&[&fake.address, ACT, parts.0.to_str().unwrap(), WORDS, file.to_str().unwrap()], lines);
    assert!(result.ends_with("JOB ok\n"), "{result}");
    let seen = fake.seen.lock().unwrap();
    let sent: Vec<String> = seen.iter().filter(|r| r.0 == "POST /prompt").map(|r| {
        assert!(!String::from_utf8_lossy(&r.1).contains("existing bar"));
        let request = Json::parse(std::str::from_utf8(&r.1).unwrap()).unwrap();
        request.get("prompt").unwrap().get("7").unwrap().get("inputs").unwrap().get("text").unwrap().text().unwrap().to_owned()
    }).collect();
    assert_eq!(sent.len(), 6);
    assert!(sent[3].starts_with("Mine. On the left, the hips drive back and forth along the direction they face") && sent[3].contains("On the right, the hips drive back and forth in firm, full strokes"), "{sent:?}");
    assert!(sent[4].contains("On both the left and the right, the hips drive back and forth along the direction they face"), "{sent:?}");
    let standard = crate::scene_words::words(|_| 0., 2, &["slide_bar:down-left", "hip_bob@left", "hip_bob@right"], None);
    assert_eq!(sent[4], format!("Mine. {standard}"));
    assert!(sent[5].contains("subtle changes") && sent[5].contains("slides diagonally down and right"), "{sent:?}");
    assert!(sent.iter().all(|s| !s.to_lowercase().contains("bar")), "{sent:?}");
    assert!(sent[3..].iter().all(|s| !s.contains("mouth") && !s.contains("lips") && !s.contains("nearly still")));
    assert!(sent[3..].iter().all(|s| s.contains("twice") && s.contains("character identity")));
    for text in &sent {
        assert!(!["all the way back", "starting pose", "original facial features", "~400", "~303", "vigorous", "forceful", "broad", "Maintain contact"].iter().any(|s| text.contains(s)), "{text}");
    }
    assert!(sent[0].starts_with("Mine. The hips drive to the right and back") && sent[0].contains("The head slides diagonally down and left"), "{sent:?}");
    assert!(sent[1].starts_with("Detail. The hips") && !sent[1].contains("blink"), "{sent:?}");
    assert!(sent[2].contains("the pose stays") && !sent[2].contains("hips"), "{sent:?}");
    let log = std::fs::read_to_string(parts.0.join("part0-ai.words")).unwrap();
    assert!(log.contains("faces=2, motions=slide_bar:down-left~303,ice_bar:body:right~400"), "{log}");
    let sent: Vec<String> = sent.iter().enumerate().map(|(i, text)| if i == 2 { format!("[quiet] {text}") } else { text.clone() }).collect();
    for (i, text) in sent.iter().enumerate() {
        assert_eq!(&std::fs::read_to_string(parts.0.join(format!("part{i}-ai.sent"))).unwrap(), text, "what the app shows is what went out");
    }
    let recent = Json::parse(&std::fs::read_to_string(recent_path(&parts.0)).unwrap()).unwrap();
    assert_eq!(recent.list().unwrap().iter().map(|s| s.text().unwrap()).collect::<Vec<_>>(), sent.iter().rev().map(|s| s.trim_start_matches("[quiet] ")).collect::<Vec<_>>());
}

/// A text typed for one part goes out as it is, without the words for every picture (they are
/// in it already where it was typed over a text sent); the other part keeps its own.
#[test]
fn act_sends_a_typed_text_for_its_part_only() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("act-typed");
    let file = parts.0.join("own.json");
    std::fs::write(&file, Words { face: "Mine.".into(), no_face: "Detail.".into() }.encode(None)).unwrap();
    let typed = "Mine. She \"waves\",\n\tslowly – 手を振る \\o/";
    let mut lines = parts.batch(2);
    lines[1] += &format!("\tnoface\tmotions=hip_bob\t{}", text_field(typed));
    let result = bridge(&[&fake.address, ACT, parts.0.to_str().unwrap(), WORDS, file.to_str().unwrap()], lines);
    assert!(result.ends_with("JOB ok\n"), "{result}");
    let sent = |i: usize| std::fs::read_to_string(parts.0.join(format!("part{i}-ai.sent"))).unwrap();
    assert_eq!(sent(0), typed);
    assert!(sent(1).starts_with("[quiet] Mine. "), "{}", sent(1));
    let seen = fake.seen.lock().unwrap();
    let out = seen.iter().filter(|r| r.0 == "POST /prompt").map(|r| Json::parse(std::str::from_utf8(&r.1).unwrap()).unwrap()).next().unwrap();
    assert_eq!(out.get("prompt").unwrap().get("7").unwrap().get("inputs").unwrap().get("text").unwrap().text(), Some(typed));
}

/// The frames, the steps and the playing speed go by how the part is to move.
#[test]
fn act_makes_a_part_as_it_is_to_move() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("act-play");
    let mut lines = parts.batch(4);
    lines[2] += &format!("\t{}", play_field(Play::Act).unwrap());
    lines[3] += &format!("\t{}\t{}", play_field(Play::Act).unwrap(), text_field("She waves."));
    lines[4] += "\tmotions=hip_bob";
    let result = bridge(&[&fake.address, ACT, parts.0.to_str().unwrap()], lines);
    assert!(result.ends_with("JOB ok\n"), "{result}");
    let asked: Vec<Json> = fake.seen.lock().unwrap().iter().filter(|r| r.0 == "POST /prompt").map(|r| Json::parse(std::str::from_utf8(&r.1).unwrap()).unwrap()).collect();
    let made = |i: usize| {
        let input = |id: &str, name: &str| asked[i].get("prompt").unwrap().get(id).unwrap().get("inputs").unwrap().get(name).unwrap().to_string();
        let sampler = |id: &str| ["steps", "start_at_step", "end_at_step"].map(|n| input(id, n)).join(" ");
        let raw = std::fs::read(parts.0.join(format!("part{i}-ai.rgb"))).unwrap();
        (input("9", "length") + &input("9", "positions"), sampler("12"), sampler("22"), crate::ai_loop::decode(&raw).unwrap().2)
    };
    let of = |length: &str, first: &str, second: &str, ms| (length.to_owned(), first.to_owned(), second.to_owned(), ms);
    assert_eq!(made(0), of("33\"0,32\"", "2 0 1", "2 1 2", 63));
    assert_eq!(made(1), of("81\"0,80\"", "4 0 2", "4 2 4", 63));
    assert_eq!(made(2), made(1));
    // The app's own motion leads: as the file says, over the draft's loop (0.64 s, 8 frames).
    assert_eq!(made(3), of("49\"0,48\"", "2 0 1", "2 1 2", 80));
    assert_eq!(std::fs::read_to_string(parts.0.join("part2-ai.sent")).unwrap(), "[act] She waves.");
    assert!(std::fs::read_to_string(parts.0.join("part1-ai.sent")).unwrap().starts_with("[act] The character turns the head"));
}

/// What the installed lettering detector finds in SCENE_PICTURES and what is kept of it, as
/// pictures beside them ("-kept.png": kept in red); CCM_DATA as below.
#[test]
#[ignore = "needs CCM_DATA and SCENE_PICTURES"]
fn balloons_in_pictures() {
    use ccm_motion_core::sfx::LetterDetector;
    let data = PathBuf::from(std::env::var("CCM_DATA").unwrap());
    let mut finder = crate::lite::lettering(&data).unwrap().unwrap();
    for path in std::env::var("SCENE_PICTURES").unwrap().split(';') {
        let picture = Seer::picture(Path::new(path)).unwrap();
        let letters = finder.detect(&picture).unwrap();
        for (kind, list) in [("balloon", &letters.bubble), ("text", &letters.text), ("sound", &letters.sound)] {
            list.iter().for_each(|l| println!("{path} {kind} {:.2} at {},{} {}x{}", l.score, l.x, l.y, l.w, l.h));
        }
        let Some(found) = crate::balloons::find(&picture, &letters) else { continue };
        let kept = crate::balloons::Kept::new(&found, picture.px.clone(), (picture.w, picture.h));
        let mut red = vec![[255u8, 0, 0].repeat(picture.w * picture.h)];
        kept.put_back(&mut red, (picture.w, picture.h));
        let save = |px: Vec<u8>, name: &str| image::RgbImage::from_raw(picture.w as u32, picture.h as u32, px).unwrap().save(path.replace(".png", name)).unwrap();
        save(red.remove(0), "-kept.png");
        save(kept.cleared(), "-sent.png");
    }
}

/// What the installed light tagger sees in SCENE_PICTURES (";" between) and the words made of
/// it; CCM_DATA: the app's data folder, with motion-lite beside it.
#[test]
#[ignore = "needs CCM_DATA and SCENE_PICTURES"]
fn words_for_pictures() {
    let data = PathBuf::from(std::env::var("CCM_DATA").unwrap());
    let mut seer = Seer::default();
    for picture in std::env::var("SCENE_PICTURES").unwrap().split(';') {
        let ((play, text), seen) = seer.look(&data, Seer::picture(Path::new(picture)).unwrap(), usize::from(!picture.contains("noface")), &[], None, None).unwrap();
        println!("{picture}\n  {seen}\n  {}", play.mark(&text));
    }
}

#[test]
fn what_the_server_lacks_is_named() {
    assert_eq!(lacking(LACKS_NODE), Some(("node", "FrameInterpolate".into())));
    assert_eq!(lacking(LACKS_MODEL), Some(("model", "rife_v4.26.safetensors".into())));
    assert_eq!(lacking(r#"{"error":{"type":"invalid_prompt","message":"Cannot execute because node CCMKeys does not exist."},"node_errors":[]}"#), Some(("node", "CCMKeys".into())));
    assert_eq!(lacking(r#"{"error":{"type":"prompt_no_outputs","message":"Prompt has no outputs"},"node_errors":{}}"#), None);
    let fake = Fake::start(Mode::Lacks);
    let parts = Parts::new("lacks");
    let out = bridge(&[&fake.address, HQ], parts.batch(2));
    assert_eq!(out, "MISSING model rife_v4.26.safetensors\nJOB error ComfyUI を使えません: モデル「rife_v4.26.safetensors」が ComfyUI にありません\n");
}

#[test]
fn the_size_asked_keeps_the_tools_shape() {
    for (w, h) in [(896, 640), (640, 896), (500, 500)] {
        let shape = crate::ai_loop::shape_for(w, h);
        let size = size_for(w, h, false);
        assert_eq!(size.0.cmp(&size.1), shape.0.cmp(&shape.1));
        assert!(size.0 % 16 == 0 && size.1 % 16 == 0);
        let ratio = |s: (usize, usize)| s.0 as f64 / s.1 as f64;
        assert!((ratio(size) / ratio(shape) - 1.).abs() < 0.05, "{size:?} {shape:?}");
        assert!((320 * 304..=384 * 272).contains(&(size.0 * size.1)), "{size:?}");
        // Face crops: the same shape, about two thirds of the pixels.
        let face = size_for(w, h, true);
        assert_eq!(face.0.cmp(&face.1), shape.0.cmp(&shape.1));
        assert!((256 * 256..=304 * 224).contains(&(face.0 * face.1)), "{face:?}");
    }
    assert!(Options::parse(&["127.0.0.1".into(), FREE.into(), "--seed".into(), "3".into()]).is_ok_and(|o| o.free && o.seed == Some(3)));
}

#[test]
fn a_workflow_without_a_named_node_is_refused() {
    let mut workflow = Json::parse(r#"{"1":{"class_type":"LoadImage","inputs":{},"_meta":{"title":"CCM key 0"}}}"#).unwrap();
    let images = vec![String::new(); 5];
    assert!(fill(&mut workflow, &images, (384, 384), None).unwrap_err().contains("CCM key 1"));
}

/// Every prompt node is filled the same whatever the part and the book's setting
/// (ComfyUI then keeps all the encodings); only the wiring says which one is used.
#[test]
fn a_part_without_a_face_is_wired_to_words_without_one() {
    for (built_in, face, expression) in [WORKFLOW, WORKFLOW_HQ, LOW_ONLY[0]].into_iter()
        .flat_map(|w| [(w, true, 0), (w, true, 1), (w, true, 49), (w, true, 50), (w, true, 100), (w, false, 0), (w, false, 50)]) {
        let mut workflow = Json::parse(built_in).unwrap();
        fill_prompts(&mut workflow, false, &Words::default(), expression, face);
        let input = |id: &str, name: &str| workflow.get(id).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
        let text = |id: &str| input(id, "text").text().unwrap().to_owned();
        assert_eq!(text("7"), PROMPT.trim());
        assert_eq!(text(LIVELY), format!("{BLINK_WORDS} {MOUTH_WORDS} {BLINK_WORDS} {}", PROMPT.trim()));
        assert_eq!(text(BLINKS), format!("{BLINK_WORDS} {}", PROMPT.trim()));
        assert_eq!((input(LIVELY, "clip"), input(BLINKS, "clip")), (input("7", "clip"), input("7", "clip")));
        assert_eq!(text("8"), PROMPT_NO_FACE);
        for word in ["blink", "mouth", "lips", "eye"] {
            assert!(!PROMPT_NO_FACE.to_lowercase().contains(word), "{word}");
        }
        // What the frames are made with.
        assert_eq!(input("9", "positive").list().unwrap()[0].text(), Some(match (face, expression) { (false, _) => "8", (true, 0) => "7", (true, 1..=49) => BLINKS, _ => LIVELY }));
    }
}

#[test]
fn a_workflow_with_one_prompt_node_gets_each_parts_words_in_it() {
    let one = r#"{"7":{"class_type":"CLIPTextEncode","inputs":{"text":""},"_meta":{"title":"CCM prompt"}},"9":{"class_type":"CCMKeys","inputs":{"positive":["7",0]}}}"#;
    for (face, words) in [(true, PROMPT.trim()), (false, PROMPT_NO_FACE)] {
        let mut workflow = Json::parse(one).unwrap();
        fill_prompts(&mut workflow, true, &Words::default(), 0, face);
        assert_eq!(workflow.get("7").unwrap().get("inputs").unwrap().get("text").unwrap().text(), Some(words));
        assert_eq!(workflow.get("9").unwrap().get("inputs").unwrap().get("positive").unwrap().list().unwrap()[0].text(), Some("7"));
    }
}

/// A workflow of the user's keeps its words; those written in the app come before them.
#[test]
fn a_users_workflow_keeps_its_words_until_the_app_has_some() {
    let mine = WORKFLOW.replace(&Json::Text(PROMPT.trim().into()).to_string(), "\"my own words\"");
    assert_ne!(mine, WORKFLOW);
    let sent = |own: bool, words: &Words, expression: u8, face: bool| {
        let mut workflow = Json::parse(&mine).unwrap();
        fill_prompts(&mut workflow, own, words, expression, face);
        ["7", LIVELY, "8"].map(|id| workflow.get(id).unwrap().get("inputs").unwrap().get("text").unwrap().text().unwrap().to_owned())
    };
    assert_eq!(sent(true, &Words::default(), 0, true), ["my own words".to_owned(), format!("{BLINK_WORDS} {MOUTH_WORDS} {BLINK_WORDS} my own words"), PROMPT_NO_FACE.to_owned()]);
    let words = Words { face: "she \"laughs\"\n笑う".into(), no_face: String::new() };
    assert_eq!(sent(true, &words, 40, true), [words.face.clone(), format!("{BLINK_WORDS} {MOUTH_WORDS} {BLINK_WORDS} {}", words.face), PROMPT_NO_FACE.to_owned()]);
    let words = Words { no_face: "cloth in the wind".into(), ..words };
    for own in [true, false] {
        assert_eq!(sent(own, &words, 0, false)[2], "cloth in the wind");
        assert_eq!(sent(own, &words, 0, false)[0], words.face);
    }
    // One node for every part: the user's words in it are for the parts without a face too.
    let one = r#"{"7":{"class_type":"CLIPTextEncode","inputs":{"text":"mine"},"_meta":{"title":"CCM prompt"}}}"#;
    let mut workflow = Json::parse(one).unwrap();
    fill_prompts(&mut workflow, true, &Words::default(), 0, false);
    assert_eq!(workflow.get("7").unwrap().get("inputs").unwrap().get("text").unwrap().text(), Some("mine"));
}

/// A node that only gives words to an encoder after it.
#[test]
fn words_from_another_kind_of_node_take_the_strength_too() {
    let text = r#"{"7":{"class_type":"PrimitiveString","inputs":{"value":""},"_meta":{"title":"CCM prompt"}},"9":{"class_type":"CLIPTextEncode","inputs":{"text":["7",0]}}}"#;
    for (expression, used) in [(0, "7"), (40, BLINKS), (60, LIVELY)] {
        let mut workflow = Json::parse(text).unwrap();
        fill_prompts(&mut workflow, true, &Words::default(), expression, true);
        assert_eq!(workflow.get("9").unwrap().get("inputs").unwrap().get("text").unwrap().list().unwrap()[0].text(), Some(used), "{expression}");
    }
}

#[test]
fn a_workflow_file_is_taken_or_refused_with_what_it_lacks() {
    let all = Takes { words: true, no_face: true, seed: true };
    for text in [WORKFLOW, WORKFLOW_HQ].into_iter().chain(LOW_ONLY) {
        assert_eq!(inspect(text), Ok(all));
        assert_eq!(inspect(&format!("\u{feff}{text}")), Ok(all));
    }
    assert_eq!(inspect("not json"), Err(Flaw::NotJson));
    // ComfyUI's own file, not its export for the API.
    assert_eq!(inspect(r#"{"nodes":[],"links":[],"version":0.4}"#), Err(Flaw::NotApi));
    let without = |title: &str| WORKFLOW.replace(&format!("\"{title}\""), "\"x\"");
    assert_eq!(inspect(&without("CCM key 2")), Err(Flaw::Title("CCM key 2".into())));
    assert_eq!(inspect(&without("CCM output")), Err(Flaw::Title("CCM output".into())));
    assert_eq!(inspect(&without("CCM prompt")), Ok(Takes { words: false, ..all }));
    assert_eq!(inspect(&without("CCM seed")), Ok(Takes { seed: false, ..all }));
    let flaw = Flaw::Input("CCM key 1".into(), "image");
    assert_eq!(flaw.text(), Flaw::explain("input/CCM key 1/image"));
    assert!(flaw.text().contains("CCM key 1") && flaw.text().contains("image"));
}

/// What the app writes out as the standard is what it sends: words, seed and size.
#[test]
fn the_exported_standard_is_what_is_sent() {
    for hq in [false, true] {
        let text = standard_workflow(hq);
        assert!(is_standard(text, hq) && !is_standard(text, !hq));
        assert!(is_standard(&Json::parse(text).unwrap().to_string(), hq));
        assert!(!is_standard(&text.replace("Fixed camera", "Zoom"), hq));
        let mut sent = Json::parse(text).unwrap();
        fill_prompts(&mut sent, false, &Words::default(), 0, true);
        let words = |w: &Json, id: &str| w.get(id).unwrap().get("inputs").unwrap().get("text").unwrap().clone();
        let file = Json::parse(text).unwrap();
        assert_eq!((words(&file, "7"), words(&file, "8")), (words(&sent, "7"), words(&sent, "8")));
        assert_eq!(file.get("12").unwrap().get("inputs").unwrap().get("noise_seed"), Some(&Json::Number("0".into())));
    }
}

#[test]
fn the_seed_is_the_workflows_own_until_one_is_given() {
    let mine = WORKFLOW.replace("\"noise_seed\": 0", "\"noise_seed\": 5");
    for (seed, sent) in [(None, "5"), (Some(9), "9")] {
        let mut workflow = Json::parse(&mine).unwrap();
        fill(&mut workflow, &vec![String::new(); 5], (352, 288), seed).unwrap();
        assert_eq!(workflow.get("12").unwrap().get("inputs").unwrap().get("noise_seed"), Some(&Json::Number(sent.into())));
    }
}

#[test]
fn the_words_file_goes_to_comfyui_as_written() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("words");
    let words = Words { face: "a \"calm\" smile\n瞬き".into(), no_face: "cloth".into() };
    assert_eq!(Words::decode(&words.encode(Some(7))), Some((words.clone(), Some(7))));
    let file = parts.0.join("words.json");
    std::fs::write(&file, words.encode(None)).unwrap();
    assert!(bridge(&[&fake.address, WORDS, &file.to_string_lossy()], parts.batch(1)).ends_with("JOB ok\n"));
    let seen = fake.seen.lock().unwrap();
    let sent = seen.iter().find(|r| r.0 == "POST /prompt").unwrap();
    let sent = Json::parse(std::str::from_utf8(&sent.1).unwrap()).unwrap();
    let text = |id: &str| sent.get("prompt").unwrap().get(id).unwrap().get("inputs").unwrap().get("text").unwrap().text().unwrap().to_owned();
    assert_eq!([text("7"), text("8")], [words.face, words.no_face]);
}

#[test]
fn a_refused_workflow_says_which_node_and_why() {
    let reply = r#"{"error":{"type":"prompt_outputs_failed_validation","message":"Prompt outputs failed validation","details":""},"node_errors":{"12":{"class_type":"KSampler","errors":[{"type":"value_bigger_than_max","message":"Value 200 bigger than max of 100","details":"cfg"}]}}}"#;
    assert_eq!(refusal(reply).unwrap(), "KSampler [12]: Value 200 bigger than max of 100 (cfg)");
    assert_eq!(refusal(r#"{"error":{"message":"No prompt provided","details":""},"node_errors":[]}"#).unwrap(), "No prompt provided");
}

#[test]
fn the_field_after_a_job_lines_four_says_the_part_has_no_face() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("noface");
    let mut lines = parts.batch(2);
    lines[2] += &format!("\t{NO_FACE}");
    assert!(bridge(&[&fake.address], lines).ends_with("JOB ok\n"));
    let seen = fake.seen.lock().unwrap();
    let wired: Vec<String> = seen.iter().filter(|r| r.0 == "POST /prompt").map(|r| {
        let sent = Json::parse(std::str::from_utf8(&r.1).unwrap()).unwrap();
        let link = sent.get("prompt").unwrap().get("9").unwrap().get("inputs").unwrap().get("positive").unwrap().list().unwrap()[0].clone();
        link.text().unwrap().to_owned()
    }).collect();
    assert_eq!(wired, ["7", "8"]);
    // The same five pictures for either.
    assert_eq!(seen.iter().filter(|r| r.0 == "POST /upload/image").count(), 10);
}

#[test]
fn parts_come_back_as_the_tools_raw_frames() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("done");
    let out = bridge(&[&fake.address, "--seed", "5"], parts.batch(2));
    assert_eq!(out, "PART 0 ok\nPROGRESS 1 2\nPART 1 ok\nPROGRESS 2 2\nJOB ok\n");
    let (w, h, frame_ms, frames) = crate::ai_loop::decode(&std::fs::read(parts.0.join("part1-ai.rgb")).unwrap()).unwrap();
    // Nine frames came: the closing one is the first again.
    assert_eq!((w, h, frames.len()), (48, 32, 8));
    let loop_ms: f64 = draft_gif::read(&std::fs::read(parts.0.join("part0.gif")).unwrap()).unwrap().delays.iter().sum::<f64>() * 1000.;
    assert_eq!(frame_ms, (loop_ms / 8.).round() as u32);
    assert_eq!(frames.iter().map(|f| f[0]).collect::<Vec<_>>(), [0, 20, 40, 60, 80, 100, 120, 140]);

    let seen = fake.seen.lock().unwrap();
    let mut uploads: Vec<_> = seen.iter().filter(|r| r.0 == "POST /upload/image").collect();
    assert_eq!(uploads.len(), 10);
    // Sent at the same time, they arrive in any order: in the order of their names (part, picture).
    uploads.sort_by_key(|(_, body)| {
        let head = String::from_utf8_lossy(&body[..body.len().min(600)]).into_owned();
        head.split("filename=\"").nth(1).and_then(|n| n.split('"').next()).unwrap().to_owned()
    });
    // The five pictures: the original, the draft every quarter round the loop,
    // the original again.
    let red_green: Vec<[u8; 2]> = uploads[..5].iter().map(|(_, body)| {
        let start = body.windows(4).position(|w| w == b"\x89PNG").unwrap();
        let p = image::load_from_memory(&body[start..]).unwrap().to_rgb8();
        assert_eq!(p.dimensions(), (320, 320));
        let p = p.get_pixel(100, 100);
        [p[0], p[1]]
    }).collect();
    assert_eq!(red_green[0], [9, 250]);
    assert_eq!(red_green[4], [9, 250]);
    for k in 1..4 {
        assert!(red_green[k][0].abs_diff(k as u8 * 60) <= 6 && red_green[k][1] < 10, "{k}: {:?}", red_green[k]);
    }
    let prompt = seen.iter().find(|r| r.0 == "POST /prompt").unwrap();
    let sent = Json::parse(std::str::from_utf8(&prompt.1).unwrap()).unwrap();
    let workflow = sent.get("prompt").unwrap();
    assert_eq!(workflow.get("100").unwrap().get("inputs").unwrap().get("image").unwrap().text(), Some("ccm/k.png [temp]"));
    assert_eq!(workflow.get("12").unwrap().get("inputs").unwrap().get("noise_seed"), Some(&Json::Number("5".into())));
    assert_eq!(workflow.get("9").unwrap().get("inputs").unwrap().get("width"), Some(&Json::Number("320".into())));
}

#[test]
fn a_draft_written_by_the_apps_own_encoder_is_read() {
    let parts = Parts::new("app-gif");
    // A still background with a square moving over it (delta frames).
    let frames = (0..8).map(|i| {
        let mut f = [200u8, 180, 160].repeat(64 * 64);
        for y in 10..30 {
            for x in 4 + i * 6..20 + i * 6 {
                f[(y * 64 + x) * 3..(y * 64 + x) * 3 + 3].copy_from_slice(&[20, 30, 120]);
            }
        }
        f
    }).collect();
    let clip = crate::gif_record::Clip { width: 64, height: 64, frames };
    std::fs::write(parts.0.join("part0.gif"), crate::gif_record::encode(&clip).unwrap()).unwrap();
    let (keys, size, loop_s) = key_pictures(&parts.0.join("part0.gif"), &parts.0.join("part0.png"), false, 5, None).unwrap();
    assert_eq!((keys.len(), size), (5, (320, 320)));
    assert!((loop_s - 0.64).abs() < 0.02, "{loop_s}");
    // A quarter round: the square has moved on from the left edge, the rest is still.
    let quarter = image::load_from_memory(&keys[1]).unwrap().to_rgb8();
    let dark = |x: u32, y: u32| quarter.get_pixel(x * 5, y * 5)[0] < 100;
    assert!(!dark(8, 20) && dark(24, 20) && !dark(50, 50));
}

#[test]
fn a_failed_job_is_reported_for_its_part_only() {
    let fake = Fake::start(Mode::Fails);
    let parts = Parts::new("fails");
    let out = bridge(&[&fake.address], parts.batch(1));
    assert_eq!(out, "MISSING failed out of memory \nPART 0 error ComfyUI のエラー: out of memory \nPROGRESS 1 1\nJOB ok\n");
}

#[test]
fn the_stop_file_takes_the_job_back_from_comfyui() {
    let fake = Fake::start(Mode::Running);
    let parts = Parts::new("stop");
    let stop = parts.0.join("stop");
    let seen = fake.seen.clone();
    let ask = stop.clone();
    std::thread::spawn(move || {
        while !seen.lock().unwrap().iter().any(|r| r.0.starts_with("GET /history")) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(ask, b"").unwrap();
    });
    let out = bridge(&[&fake.address, "--stop-file", stop.to_str().unwrap()], parts.batch(2));
    assert_eq!(out, format!("JOB error {STOPPED}\n"));
    let requests = fake.requests();
    assert!(requests.iter().any(|r| r == "POST /queue") && requests.iter().any(|r| r == "POST /interrupt"), "{requests:?}");
    // Both parts were queued at once; both are taken back.
    assert_eq!(requests.iter().filter(|r| *r == "POST /prompt").count(), 2);
    let deleted = fake.seen.lock().unwrap().iter().find(|r| r.0 == "POST /queue").map(|r| r.1.clone()).unwrap();
    assert_eq!(std::str::from_utf8(&deleted).unwrap(), r#"{"delete":["job-1","job-1"]}"#);
}

/// The page changed while a part was made ahead: nearly done it is kept, else not, and
/// the parts behind it go either way.
#[test]
fn a_part_nearly_done_is_finished_before_leaving() {
    for (pace, kept) in [("1.0,-", true), ("100.0,1.0", false), ("-,1.0", false)] {
        let fake = Fake::start(Mode::Late);
        let parts = Parts::new("nearly");
        let stop = parts.0.join("stop");
        let (seen, ask) = (fake.seen.clone(), stop.clone());
        std::thread::spawn(move || {
            while !seen.lock().unwrap().iter().any(|r| r.0.starts_with("GET /history")) {
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::write(ask.with_extension("new"), NEARLY).unwrap();
            std::fs::rename(ask.with_extension("new"), ask).unwrap();
        });
        let out = bridge(&[&fake.address, "--stop-file", stop.to_str().unwrap(), PACE, pace], parts.batch(2));
        let out: String = out.lines().filter(|l| !l.starts_with(DOING)).map(|l| format!("{l}\n")).collect();
        let made = if kept { "PART 0 ok\nPROGRESS 1 2\n" } else { "" };
        assert_eq!(out, format!("{made}JOB error {STOPPED}\n"), "{pace}");
        assert_eq!(parts.0.join("part0-ai.rgb").exists(), kept);
        let deleted = fake.seen.lock().unwrap().iter().find(|r| r.0 == "POST /queue").map(|r| r.1.clone()).unwrap();
        assert_eq!(std::str::from_utf8(&deleted).unwrap(), r#"{"delete":["job-1"]}"#, "the one behind it first");
    }
    assert_eq!((stay(10., Some(14.)), stay(8., Some(14.)), stay(10., None)), (17., 0., 0.));
}

/// Several screens are sent at once: the time behind the others is told to the app, which
/// does not count it, and a part not begun is given back at once when the page changes.
#[test]
fn a_part_behind_others_waits_and_is_given_back_at_once() {
    let fake = Fake::start(Mode::Behind);
    let parts = Parts::new("behind");
    let out = bridge(&[&fake.address], parts.batch(1));
    assert!(out.starts_with(&format!("{QUEUED}\n{QUEUED}\n")) && out.ends_with("PART 0 ok\nPROGRESS 1 1\nJOB ok\n"), "{out}");
    // Every request takes a port for two minutes: no result is asked for meanwhile.
    let requests = fake.requests();
    let begun = requests.iter().enumerate().filter(|r| r.1 == "GET /queue").nth(3).unwrap().0;
    assert_eq!(requests[..begun].iter().filter(|r| r.starts_with("GET /history")).count(), 1, "{requests:?}");

    let fake = Fake::start(Mode::Pending);
    let parts = Parts::new("pending");
    let stop = parts.0.join("stop");
    let (seen, ask) = (fake.seen.clone(), stop.clone());
    std::thread::spawn(move || {
        while !seen.lock().unwrap().iter().any(|r| r.0 == "GET /queue") {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(ask.with_extension("new"), NEARLY).unwrap();
        std::fs::rename(ask.with_extension("new"), ask).unwrap();
    });
    // By its time alone it would count as nearly done and be waited for.
    let started = Instant::now();
    let out = bridge(&[&fake.address, "--stop-file", stop.to_str().unwrap(), PACE, "1.0,-"], parts.batch(1));
    assert!(out.ends_with(&format!("JOB error {STOPPED}\n")) && !out.contains("PART"), "{out}");
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    assert!(fake.requests().iter().any(|r| r == "POST /queue"));
}

/// Under the app's name, and the app is told which prompt is which part.
#[test]
fn the_apps_name_goes_with_the_prompt() {
    let fake = Fake::start(Mode::Done);
    let parts = Parts::new("client");
    let out = bridge(&[&fake.address, CLIENT, "abc123"], parts.batch(2));
    let body = fake.seen.lock().unwrap().iter().find(|r| r.0 == "POST /prompt").map(|r| String::from_utf8(r.1.clone()).unwrap()).unwrap();
    let body = Json::parse(&body).unwrap();
    assert_eq!(body.get("client_id").and_then(Json::text), Some("abc123"));
    assert!(body.get("prompt").is_some());
    let sent: Vec<&str> = out.lines().filter(|l| l.starts_with(SENT)).collect();
    assert!(sent.len() == 2 && sent[1].starts_with("SENT 1 job-1 ") && sent[1].contains("14:0.750:3"), "{out}");
    let plain = bridge(&[&fake.address], parts.batch(1));
    assert!(!plain.contains(SENT));
    let last = fake.seen.lock().unwrap().iter().rfind(|r| r.0 == "POST /prompt").map(|r| String::from_utf8(r.1.clone()).unwrap()).unwrap();
    assert!(!last.contains("client_id"));
}

/// The percentage is by the last part's time, from when ComfyUI began this one.
#[test]
fn a_part_being_made_tells_about_how_far_it_is() {
    let parts = Parts::new("doing");
    let told = |mode, pace: &str| -> Vec<f64> {
        let fake = Fake::start(mode);
        bridge(&[&fake.address, PACE, pace], parts.batch(2)).lines().filter_map(|l| l.strip_prefix(DOING)?.parse().ok()).collect()
    };
    let seen = told(Mode::Late, "2.0,-");
    assert!(seen.len() > 3 && seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert!(seen[0] < 0.2 && seen.iter().all(|f| (0. ..0.5).contains(f)), "the first of two parts: {seen:?}");
    assert!(told(Mode::Late, "-,-").is_empty(), "nothing to go by yet");
    assert!(told(Mode::Behind, "2.0,2.0").first().is_none_or(|f| *f < 0.1), "the time behind others is not counted");
    assert_eq!((about_done(7., [Some(14.), None], true), about_done(7., [Some(14.), None], false)), (Some(0.5), Some(0.5)));
    assert_eq!((about_done(99., [None, Some(14.)], false), about_done(9., [None, None], true)), (Some(0.95), None));
}

#[test]
fn a_parts_time_comes_from_comfyuis_history() {
    let entry = Json::parse(r#"{"status":{"messages":[["execution_start",{"prompt_id":"a","timestamp":1798460000000}],["execution_cached",{"nodes":[],"timestamp":1798460000100}],["execution_success",{"timestamp":1798460014250}]]}}"#).unwrap();
    assert_eq!(took(&entry), Some(14.25));
    assert_eq!(took(&Json::parse(r#"{"status":{"messages":[]}}"#).unwrap()), None);
    assert_eq!(parse_pace(&pace_text(&[Some(14.25), None])), Some([Some(14.2), None]));
}

/// On this PC's GPU the app loads its own models as soon as the bridge answers,
/// so the stopped job and ComfyUI's models must have left the card by then.
#[test]
fn a_shared_gpu_is_given_back_only_once_comfyui_has_left_it() {
    let fake = Fake::start(Mode::Slow);
    let parts = Parts::new("shared");
    let stop = parts.0.join("stop");
    let seen = fake.seen.clone();
    let ask = stop.clone();
    std::thread::spawn(move || {
        while !seen.lock().unwrap().iter().any(|r| r.0.starts_with("GET /history")) {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::fs::write(ask, b"").unwrap();
    });
    let out = bridge(&[&fake.address, FREE, "--stop-file", stop.to_str().unwrap()], parts.batch(1));
    assert_eq!(out, format!("JOB error {STOPPED}\n"));
    let requests = fake.requests();
    let interrupt = requests.iter().position(|r| r == "POST /interrupt").unwrap();
    let free = requests.iter().position(|r| r == "POST /free").unwrap();
    let looks = |all: &[String], what: &str| all.iter().filter(|r| *r == what).count();
    assert!(interrupt < free && looks(&requests[interrupt..free], "GET /queue") > 2, "the job was still running: {requests:?}");
    assert!(looks(&requests[free..], "GET /system_stats") > 2, "the models were still there: {requests:?}");
}

#[test]
fn an_unreachable_server_ends_the_batch_and_the_check() {
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let parts = Parts::new("away");
    let out = bridge(&[&free], parts.batch(3));
    assert!(out.starts_with(&format!("JOB error ComfyUI を使えません: {free}: ")) && out.lines().count() == 1, "{out}");
    assert!(check(&free).is_err());
    assert_eq!(check(&Fake::start(Mode::Done).address).unwrap(), "ComfyUI 0.9.9 / Test GPU");
}

#[test]
fn chunked_replies_are_read() {
    let reply = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
    assert_eq!(read_reply(&reply[..]).unwrap(), (200, b"abcde".to_vec()));
    assert!(read_reply(&b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nshort"[..]).is_err());
}

/// The ways of handing a part to ComfyUI with `comfy_fast` off and on: the same key
/// pictures, and the time of each step. Saved frames of a part (PNGs) in RIFE_FRAMES.
#[test]
#[ignore = "needs RIFE_FRAMES; writes ccm-test.txt next to the test"]
fn the_fast_way_hands_over_the_same_pictures() {
    let Some(dir) = std::env::var_os("RIFE_FRAMES").map(PathBuf::from) else { return };
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "png")).collect();
    files.sort();
    let frames: Vec<_> = files.iter().map(|p| image::open(p).unwrap().to_rgb8()).collect();
    let (width, height) = (frames[0].width() as usize, frames[0].height() as usize);
    let clip = crate::gif_record::Clip { width, height, frames: frames.iter().map(|f| f.as_raw().clone()).collect() };
    let parts = Parts::new("fast");
    let png = parts.0.join("clean.png");
    frames[0].save(&png).unwrap();
    let switch = std::env::current_exe().unwrap().with_file_name("ccm-test.txt");
    let mut made = Vec::new();
    for fast in [false, true, false, true] {
        std::fs::write(&switch, if fast { "comfy_fast = on" } else { "comfy_fast = off" }).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1200));
        assert_eq!(crate::test_switches::get().comfy_fast, fast);
        let t = std::time::Instant::now();
        let bytes = if fast { crate::gif_record::encode_indexed(&clip) } else { crate::gif_record::encode(&clip) }.unwrap();
        let (draft, size) = (parts.0.join("draft"), bytes.len());
        std::fs::write(&draft, bytes).unwrap();
        let written = t.elapsed();
        let t = std::time::Instant::now();
        let (keys, ..) = key_pictures(&draft, &png, false, 5, None).unwrap();
        eprintln!("fast={fast}: {} frames {width}x{height}, draft {:.3} s ({} KB), key pictures {:.3} s", clip.frames.len(),
            written.as_secs_f32(), size / 1000, t.elapsed().as_secs_f32());
        made.push(keys);
    }
    let _ = std::fs::remove_file(&switch);
    assert!(made.windows(2).all(|m| m[0] == m[1]));
}
