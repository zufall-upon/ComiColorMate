use super::*;
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The connection is the whole app's: one test at a time has it.
static ALONE: Mutex<()> = Mutex::new(());

fn text(kind: u8, last: bool, body: &[u8]) -> Vec<u8> {
    let mut out = vec![kind | if last { 0x80 } else { 0 }];
    if body.len() < 126 { out.push(body.len() as u8) } else {
        out.push(126);
        out.extend((body.len() as u16).to_be_bytes());
    }
    out.extend(body);
    out
}

fn executing(id: &str, node: &str) -> String {
    format!(r#"{{"type":"executing","data":{{"node":"{node}","display_node":"{node}","prompt_id":"{id}"}}}}"#)
}

#[test]
fn frames_come_whole_in_pieces_and_between_pictures() {
    let long = "x".repeat(300);
    let mut all = text(1, true, b"one");
    all.extend(text(2, true, &[7; 200]));
    all.extend(text(1, false, b"t"));
    all.extend(text(9, true, b"hi"));
    all.extend(text(0, false, b"w"));
    all.extend(text(0, true, b"o"));
    all.extend(text(1, true, long.as_bytes()));
    all.extend(text(8, true, &[]));
    let (mut frames, mut got) = (Frames::default(), Vec::new());
    for b in all {
        frames.bytes.push(b);
        while let Some(f) = frames.next().unwrap() {
            if f != Frame::Other { got.push(f); }
        }
    }
    assert_eq!(got, [Frame::Text("one".into()), Frame::Ping(b"hi".to_vec()), Frame::Text("two".into()), Frame::Text(long), Frame::Close]);
    let mut masked = Frames { bytes: own_frame(9, b"abc"), text: None };
    assert!(masked.next().is_err(), "a server does not mask");
}

#[test]
fn the_stages_come_from_what_the_nodes_are() {
    let of = |file: &str| plan(&Json::parse(file).unwrap());
    let starts = |p: &[Stage]| -> Vec<(String, u32)> { p.iter().map(|s| (s.node.clone(), (s.from * 100.).round() as u32)).collect() };
    let act = of(include_str!("../docs/comfyui/workflow_act.json"));
    assert_eq!(starts(&act).into_iter().filter(|s| s.1 > 0).collect::<Vec<_>>(), [("9", 6), ("12", 18), ("22", 47), ("14", 75), ("17", 95)].map(|(n, f)| (n.to_owned(), f)));
    // One sampler has the whole stretch.
    let low = of(include_str!("../docs/comfyui/workflow_low_only.json"));
    assert_eq!(starts(&low).iter().map(|s| s.1).filter(|f| *f > 0).collect::<Vec<_>>(), [6, 18, 75, 95]);
    assert_eq!(parse_plan(&plan_text(&act)).iter().map(|s| &s.node).collect::<Vec<_>>(), act.iter().map(|s| &s.node).collect::<Vec<_>>());
    assert!(parse_plan("").is_empty() && plan(&Json::parse("[]").unwrap()).is_empty());
}

#[test]
fn a_prompt_goes_on_only_forward_and_keeps_to_its_stage() {
    let plan = plan(&Json::parse(include_str!("../docs/comfyui/workflow_act.json")).unwrap());
    let (t, mut hub) = (Instant::now(), Hub::default());
    let at = |s: f64| t + Duration::from_secs_f64(s);
    let mut seen = Vec::new();
    let mut look = |hub: &mut Hub, s: f64| {
        let f = hub.heard.get_mut("a").and_then(|h| h.part(at(s), &mut hub.took));
        seen.extend(f);
        f.map(|f| (f * 100.).round() as i32)
    };
    // Heard before the bridge has told of it.
    hub.hear(&executing("a", "7"), at(0.));
    assert_eq!(look(&mut hub, 0.1), None);
    hub.heard.get_mut("a").unwrap().plan = plan;
    assert_eq!(look(&mut hub, 0.), Some(0));
    hub.hear(&executing("a", "9"), at(1.));
    assert_eq!(look(&mut hub, 1.), Some(6));
    hub.hear(&executing("a", "12"), at(3.));
    hub.hear(r#"{"type":"progress","data":{"value":1,"max":1,"prompt_id":"a","node":"12"}}"#, at(3.1));
    assert_eq!(look(&mut hub, 3.), Some(18));
    // However long it takes, not past the next stage's start.
    assert_eq!(look(&mut hub, 60.), Some(45));
    hub.hear(&executing("a", "22"), at(63.));
    assert_eq!(look(&mut hub, 63.), Some(47));
    assert_eq!((hub.took[&180] - 60.).abs() < 0.01, true, "the next one is shown by this time");
    // Another card takes it over from the beginning.
    hub.hear(&executing("a", "7"), at(70.));
    assert!(look(&mut hub, 70.) >= Some(47));
    hub.hear(&executing("a", "14"), at(90.));
    hub.hear(&executing("a", "17"), at(93.));
    assert_eq!(look(&mut hub, 93.), Some(95));
    hub.hear(r#"{"type":"execution_success","data":{"prompt_id":"a"}}"#, at(94.));
    assert_eq!(look(&mut hub, 94.), Some(100));
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    // Several steps are told one by one.
    hub.heard.entry("b".into()).or_default().plan = parse_plan("1:0.2:9,2:0.8:9");
    hub.hear(&executing("b", "1"), at(0.));
    hub.hear(r#"{"type":"progress","data":{"value":10,"max":20,"prompt_id":"b","node":"1"}}"#, at(0.));
    assert!((hub.heard.get_mut("b").unwrap().part(at(0.), &mut HashMap::new()).unwrap() - 0.5).abs() < 0.001);
    hub.hear("nonsense", at(0.));
}

/// A server that sends what it is told to every connection.
fn server(refuse: bool) -> (String, Arc<Mutex<Vec<TcpStream>>>, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (all, count): (Arc<Mutex<Vec<TcpStream>>>, _) = (Arc::default(), Arc::new(AtomicUsize::new(0)));
    let (keep, seen) = (all.clone(), count.clone());
    std::thread::spawn(move || for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let (mut head, mut byte) = (Vec::new(), [0]);
        while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) > 0 { head.push(byte[0]); }
        assert!(String::from_utf8_lossy(&head).starts_with(&format!("GET /ws?clientId={} HTTP/1.1", client())));
        seen.fetch_add(1, Ordering::SeqCst);
        let _ = stream.write_all(if refuse { b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n" } else { b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n" });
        if !refuse { keep.lock().unwrap().push(stream); }
    });
    (address, all, count)
}

fn until(what: impl Fn() -> bool) {
    let t = Instant::now();
    while !what() {
        assert!(t.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn four_batches_share_one_connection_which_comes_back_and_goes_with_the_last() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (address, streams, count) = server(false);
    let say = |line: String| for s in streams.lock().unwrap().iter_mut() { let _ = s.write_all(&text(1, true, line.as_bytes())); };
    let mut all: Vec<Watch> = (0..4).map(|_| Watch::open(&address, 1)).collect();
    assert!(all[0].connected());
    for (i, w) in all.iter_mut().enumerate() { w.sent(0, &format!("p{i}"), parse_plan("1:0:900,2:0.5:900")); }
    say(executing("p2", "2"));
    until(|| all[2].part(0).is_some());
    assert!(all[2].part(0).unwrap() >= 0.5);
    assert_eq!([all[0].part(0), all[1].part(0), all[3].part(0)], [None; 3], "the others still wait");
    say(executing("p0", "1"));
    until(|| all[0].part(0).is_some());
    assert!(all[0].part(0).unwrap() < 0.1 && all[1].part(0).is_none());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    // The other side goes away for a while: what was heard stays, and more follows.
    streams.lock().unwrap().clear();
    until(|| count.load(Ordering::SeqCst) == 2 && !streams.lock().unwrap().is_empty() && all[0].connected());
    assert!(all[2].part(0).unwrap() >= 0.5);
    say(r#"{"type":"execution_success","data":{"prompt_id":"p2"}}"#.into());
    until(|| all[2].part(0) == Some(1.));
    drop(all);
    until(|| !hub().running);
    assert!(!hub().connected && hub().heard.is_empty());
    // It said goodbye.
    let mut end = Vec::new();
    let mut last = streams.lock().unwrap().pop().unwrap();
    last.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    last.read_to_end(&mut end).unwrap();
    assert_eq!((end[0], end[1]), (0x88, 0x82));
}

/// What the app shows of a batch of two parts, from the bridge's lines and the notices.
#[test]
fn a_batch_waits_then_goes_by_the_notices_or_else_by_the_estimate() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    assert!(Notices::new(None, 1).is_none(), "this PC's tool tells for itself");
    let (address, streams, _) = server(false);
    let say = |line: String| for s in streams.lock().unwrap().iter_mut() { let _ = s.write_all(&text(1, true, line.as_bytes())); };
    let mut n = Notices::new(Some(&address), 2).unwrap();
    assert_eq!(n.fraction(), None);
    n.line("SENT 0 x 1:0.500:900,2:0.900:900");
    n.line("SENT 1 y 1:0.500:900,2:0.900:900");
    n.line("QUEUED");
    n.line("DOING 0.300");
    assert_eq!(n.fraction(), None, "an estimate does not come before the notices");
    say(executing("x", "1"));
    until(|| n.fraction().is_some());
    assert!((n.fraction().unwrap() - 0.25).abs() < 0.01);
    n.line("PART 0 ok");
    assert!((n.fraction().unwrap() - 0.5).abs() < 0.01, "the second one waits");
    say(executing("y", "2"));
    until(|| n.fraction().unwrap() > 0.9);
    drop(n);
    until(|| !hub().running);
    // No WebSocket: the estimate at once.
    let (address, _streams, _) = server(true);
    let mut n = Notices::new(Some(&address), 1).unwrap();
    n.line("SENT 0 z 1:0.5:900");
    assert_eq!(n.fraction(), None);
    n.line("DOING 0.300");
    assert_eq!(n.fraction(), Some(0.3));
    drop(n);
    until(|| !hub().running);
}

/// Against the real ComfyUI: CCM_TEST_EXE the built app, CCM_TEST_ADDRESS, CCM_TEST_PARTS a
/// folder with p0..p3 as .gif and .png, CCM_TEST_DATA the app's data folder, CCM_TEST_RUNS
/// how many at once and how many rounds ("4x5").
#[test]
#[ignore]
fn real_parts_side_by_side_tell_how_far_they_are() {
    use std::io::BufRead;
    let var = |k: &str| std::env::var(k).unwrap();
    let (address, parts, runs) = (var("CCM_TEST_ADDRESS"), var("CCM_TEST_PARTS"), var("CCM_TEST_RUNS"));
    let (at_once, rounds) = runs.split_once('x').map(|(a, b)| (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap())).unwrap();
    let started = Instant::now();
    let connections = || {
        let out = std::process::Command::new("netstat").args(["-an", "-p", "tcp"]).output().unwrap().stdout;
        let port = format!(":{} ", address.rsplit(':').next().unwrap());
        let lines: Vec<String> = String::from_utf8_lossy(&out).lines().filter(|l| l.contains(&port)).map(str::to_owned).collect();
        lines.len()
    };
    let finished = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for k in 0..at_once {
            let (address, parts, finished) = (&address, &parts, &finished);
            scope.spawn(move || for round in 0..rounds {
                std::thread::sleep(Duration::from_millis(if round == 0 { 700 * k as u64 } else { 0 }));
                let mut child = std::process::Command::new(var("CCM_TEST_EXE")).args([crate::comfy::FLAG, address, "--act", &var("CCM_TEST_DATA"), crate::comfy::PACE, "13.5,13.5", crate::comfy::CLIENT, client()])
                    .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().unwrap();
                let mut n = Notices::new(Some(address), 1).unwrap();
                let live = n.watch.connected();
                let mut input = child.stdin.take().unwrap();
                let p = k % 4;
                write!(input, "BATCH\t1\n{parts}/p{p}.gif\t{parts}/p{p}.png\t{parts}/w{k}\t{parts}/x.ckpt\tfaces=1\n").unwrap();
                input.flush().unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                let out = std::io::BufReader::new(child.stdout.take().unwrap());
                std::thread::spawn(move || for l in out.lines().map_while(Result::ok) { let _ = tx.send(l); });
                let (mut shown, mut most, mut end) = (Vec::<(f32, String)>::new(), 0f32, String::new());
                while end.is_empty() {
                    if let Ok(line) = rx.recv_timeout(Duration::from_millis(100)) {
                        n.line(&line);
                        if line.starts_with("JOB") || line.starts_with("PART 0 error") { end = line; }
                    }
                    let now = n.fraction();
                    if let Some(f) = now { assert!(f >= most - 0.0001, "back from {most} to {f}"); most = f; }
                    let said = now.map_or("wait".into(), |f| format!("{:.0}", f * 100.));
                    if shown.last().is_none_or(|s| s.1 != said) { shown.push((started.elapsed().as_secs_f32(), said)); }
                }
                drop(input);
                let _ = child.wait();
                assert_eq!(end, "JOB ok");
                let count = finished.fetch_add(1, Ordering::SeqCst) + 1;
                let first = shown.iter().find(|s| s.1 != "wait").map_or(0., |s| s.0);
                println!("run {k}.{round} notices {live} at {:.1} begun {first:.1}: {} (nr {count}, {} connections)", started.elapsed().as_secs_f32(), shown.iter().map(|s| s.1.as_str()).collect::<Vec<_>>().join(" "), connections());
            });
        }
    });
    println!("all {} in {:.0} s; stages took {:?}", finished.load(Ordering::SeqCst), started.elapsed().as_secs_f32(), hub().took);
    until(|| !hub().running);
}

#[test]
fn without_a_connection_nothing_is_told() {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let (address, _streams, count) = server(true);
    let mut w = Watch::open(&address, 1);
    w.sent(0, "a", parse_plan("1:0:1"));
    assert!(!w.connected() && w.part(0).is_none());
    // Tried again now and then, not all the time.
    assert!((2..30).contains(&count.load(Ordering::SeqCst)));
    drop(w);
    until(|| !hub().running);
}
