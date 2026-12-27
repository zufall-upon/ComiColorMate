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
    Fails,
    /// The workflow is refused: an interpolation model is not there.
    Lacks,
    /// Like the real one: an interrupted job goes on to the end of its step (two
    /// more looks at the queue), and the models leave the card a little after /free.
    Slow,
}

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
                let reply = if mode == Mode::Slow { Self::slow(&log.lock().unwrap()) } else { None }.unwrap_or_else(|| Self::reply(&request, mode));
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
                Mode::Running | Mode::Lacks | Mode::Slow => text("{}"),
                Mode::Fails => text(r#"{"job-1":{"outputs":{},"status":{"status_str":"error","completed":false,"messages":[["execution_start",{}],["execution_error",{"exception_message":"out of memory\n"}]]}}}"#),
                Mode::Done => {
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

/// The 24 GB recipe (both models, 5 keys, 29 frames) kept as a replacement file.
const REPLACEMENT: &str = include_str!("../docs/comfyui/workflow_24gb.json");
/// Those without the HIGH model, kept as replacements too.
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
    for (built_in, count, pixels) in [(WORKFLOW, 5, 352 * 288), (WORKFLOW_HQ, 5, 432 * 352), (WORKFLOW_NO_FACE, 9, 352 * 288), (WORKFLOW_HQ_NO_FACE, 9, 432 * 352), (REPLACEMENT, 5, 352 * 288), (LOW_ONLY[0], 5, 352 * 288), (LOW_ONLY[1], 5, 432 * 352)] {
        let mut workflow = Json::parse(built_in).unwrap();
        assert_eq!(key_count(&workflow), Ok(count));
        assert_eq!(asked_pixels(&workflow), Some(pixels));
        let images: Vec<String> = (0..count).map(|k| format!("ccm/{k}.png [temp]")).collect();
        assert_eq!(fill(&mut workflow, &images, (272, 384), 7).unwrap(), "17");
        fill_prompts(&mut workflow, 0, true);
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

/// The video model packs four frames at a time (after the first). A key inside such
/// a group is mixed with the empty frames after it: the pictures taken at frames 7
/// and 35 came out dark and coarse, and a screentone pulsed twice a loop.
#[test]
fn the_built_in_workflows_put_every_key_last_in_its_group_of_frames() {
    for (built_in, count) in [(WORKFLOW, 5), (WORKFLOW_HQ, 5), (WORKFLOW_NO_FACE, 9), (WORKFLOW_HQ_NO_FACE, 9), (LOW_ONLY[0], 5), (LOW_ONLY[1], 5)] {
        let workflow = Json::parse(built_in).unwrap();
        let input = |id: usize, name: &str| workflow.get(&id.to_string()).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
        let number = |id: usize, name: &str| match input(id, name) {
            Json::Number(n) => n.parse::<usize>().unwrap(),
            other => panic!("{id}.{name}: {other:?}"),
        };
        let keys: Vec<usize> = input(9, "positions").text().unwrap().split(',').map(|p| p.parse().unwrap()).collect();
        assert_eq!(keys.len(), count);
        assert!(keys.windows(2).all(|k| k[0] < k[1]) && keys.iter().all(|k| k % 4 == 0), "{keys:?}");
        assert_eq!((keys[0], keys[count - 1]), (0, number(9, "length") - 1));
        let shown = input(17, "images").list().unwrap()[0].text().unwrap().to_owned();
        if count == 5 {
            // With a face every made frame is shown: with only those at the keys kept,
            // a blink or a word between two keys was lost.
            assert_eq!(shown, "14");
            continue;
        }
        // Without one the pictures at the keys are taken, RIFE makes those between;
        // the loop's first is the last key's (the same drawing), as sharp as the rest.
        assert_eq!(shown, "64");
        for k in 1..8 {
            assert_eq!(number(300 + k, "batch_index"), keys[k]);
        }
        assert_eq!(number(60, "batch_index"), keys[8]);
    }
}

/// A model whose nodes the last request lacked is read from the disk again: a page
/// with parts of both kinds would load the HIGH model for every other part.
#[test]
fn the_built_in_workflows_name_the_same_models() {
    for (face, no_face) in [(WORKFLOW, WORKFLOW_NO_FACE), (WORKFLOW_HQ, WORKFLOW_HQ_NO_FACE)] {
        let (face, no_face) = (Json::parse(face).unwrap(), Json::parse(no_face).unwrap());
        for id in ["5", "6", "10", "40", "11", "110", "140", "111"] {
            assert!(face.get(id).is_some(), "{id}");
            assert_eq!(face.get(id), no_face.get(id), "{id}");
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
    assert_eq!(input("9", "length"), Json::Number("65".into()));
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
        let size = size_for(w, h);
        assert_eq!(size.0.cmp(&size.1), shape.0.cmp(&shape.1));
        assert!(size.0 % 16 == 0 && size.1 % 16 == 0);
        let ratio = |s: (usize, usize)| s.0 as f64 / s.1 as f64;
        assert!((ratio(size) / ratio(shape) - 1.).abs() < 0.05, "{size:?} {shape:?}");
        // Face crops too are asked about as many pixels as the workflow's 352x288.
        assert!((320 * 304..=384 * 272).contains(&(size.0 * size.1)), "{size:?}");
    }
    assert!(Options::parse(&["127.0.0.1".into(), FREE.into(), "--seed".into(), "3".into()]).is_ok_and(|o| o.free && o.seed == 3));
}

#[test]
fn a_workflow_without_a_named_node_is_refused() {
    let mut workflow = Json::parse(r#"{"1":{"class_type":"LoadImage","inputs":{},"_meta":{"title":"CCM key 0"}}}"#).unwrap();
    let images = vec![String::new(); 5];
    assert!(fill(&mut workflow, &images, (384, 384), 0).unwrap_err().contains("CCM key 1"));
}

/// Both prompt nodes are filled whatever the part (ComfyUI then keeps both
/// encodings); only the wiring says which one is used.
#[test]
fn a_part_without_a_face_is_wired_to_words_without_one() {
    for (built_in, face) in [(WORKFLOW, true), (WORKFLOW_NO_FACE, false), (WORKFLOW_HQ, true), (WORKFLOW_HQ_NO_FACE, false), (REPLACEMENT, true), (REPLACEMENT, false)] {
        let mut workflow = Json::parse(built_in).unwrap();
        fill_prompts(&mut workflow, 50, face);
        let input = |id: &str, name: &str| workflow.get(id).unwrap().get("inputs").unwrap().get(name).unwrap().clone();
        let text = |id: &str| input(id, "text").text().unwrap().to_owned();
        assert!(text("7").ends_with(" The blink and the mouth movement are clearly visible."));
        assert_eq!(text("8"), PROMPT_NO_FACE);
        for word in ["blink", "mouth", "lips", "eye"] {
            assert!(!PROMPT_NO_FACE.to_lowercase().contains(word), "{word}");
        }
        // What the frames are made with: the built-in ones go through the unused
        // "CCM use body" switch, the kept one straight from the prompt's node.
        let used = if built_in == REPLACEMENT { ("9", "positive") } else { ("30", "on_false") };
        assert_eq!(input(used.0, used.1).list().unwrap()[0].text(), Some(if face { "7" } else { "8" }));
    }
}

#[test]
fn a_workflow_with_one_prompt_node_gets_each_parts_words_in_it() {
    let one = r#"{"7":{"class_type":"CLIPTextEncode","inputs":{"text":""},"_meta":{"title":"CCM prompt"}},"9":{"class_type":"CCMKeys","inputs":{"positive":["7",0]}}}"#;
    for (face, words) in [(true, PROMPT.trim()), (false, PROMPT_NO_FACE)] {
        let mut workflow = Json::parse(one).unwrap();
        fill_prompts(&mut workflow, 0, face);
        assert_eq!(workflow.get("7").unwrap().get("inputs").unwrap().get("text").unwrap().text(), Some(words));
        assert_eq!(workflow.get("9").unwrap().get("inputs").unwrap().get("positive").unwrap().list().unwrap()[0].text(), Some("7"));
    }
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
        let link = sent.get("prompt").unwrap().get("30").unwrap().get("inputs").unwrap().get("on_false").unwrap().list().unwrap()[0].clone();
        link.text().unwrap().to_owned()
    }).collect();
    assert_eq!(wired, ["7", "8"]);
    // Five pictures for the one with a face, nine for the other.
    assert_eq!(seen.iter().filter(|r| r.0 == "POST /upload/image").count(), 14);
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
    let uploads: Vec<_> = seen.iter().filter(|r| r.0 == "POST /upload/image").collect();
    assert_eq!(uploads.len(), 10);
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
    let (keys, size, loop_s) = key_pictures(&parts.0.join("part0.gif"), &parts.0.join("part0.png"), 5, None).unwrap();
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
    assert_eq!(out, "PART 0 error ComfyUI のエラー: out of memory \nPROGRESS 1 1\nJOB ok\n");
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
