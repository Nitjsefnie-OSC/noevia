use super::*;

fn a_live() -> Arc<Live> {
    Live::new(LiveStatus::default(), Instant::now())
}

fn headers(ticket: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("x-noevia-ticket", HeaderValue::from_str(ticket).unwrap());
    h
}

/// A followed call whose request was `body`, with its answer begun as a stream.
fn a_call(live: &Arc<Live>, body: &str) -> (LiveCall, Bytes) {
    let sched = Scheduler::new(inference_admission::Config::default());
    let turn = live.turn(Lane::User, &headers("t"), None, false);
    let mut call = live.run(&sched, "m", Priority::User, turn);
    let sent = call.ask(Bytes::copy_from_slice(body.as_bytes()), false);
    call.headers(200, true);
    (call, sent)
}

const STREAMED: &str = r#"{"model":"m","stream":true}"#;

fn progress_event(done: u64) -> String {
    format!(
        "data: {{\"choices\":[{{\"finish_reason\":null,\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":null}}}}],\"created\":1,\"object\":\"chat.completion.chunk\",\"prompt_progress\":{{\"total\":9000,\"cache\":1000,\"processed\":{done},\"time_ms\":{done}}}}}\n\n"
    )
}

/// An answer as the engine writes it, with (`asked`) and without the progress events.
fn an_answer(asked: bool) -> String {
    let mut text = String::new();
    for done in [1000, 5000, 9000] {
        if asked {
            text += &progress_event(done);
        }
    }
    text += "data: {\"choices\":[{\"finish_reason\":null,\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\n\n";
    text += ":\n\n";
    text += "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"hm\"}}]}\n\n";
    // Text that speaks of the field is text.
    text +=
        "data: {\"choices\":[{\"delta\":{\"content\":\"\\\"prompt_progress\\\": {} é\"}}]}\r\n\r\n";
    text += "\n";
    text += "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    text += "data: [DONE]\n\n";
    text
}

fn passed(call: &mut LiveCall, pieces: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for piece in pieces {
        out.extend_from_slice(&call.feed(&Bytes::copy_from_slice(piece)));
    }
    out.extend_from_slice(&call.rest());
    out
}

#[test]
fn the_client_gets_the_same_bytes_wherever_the_stream_is_cut() {
    let live = a_live();
    let from_engine = an_answer(true).into_bytes();
    let as_today = an_answer(false).into_bytes();
    for at in 0..=from_engine.len() {
        let (mut call, _) = a_call(&live, STREAMED);
        let out = passed(&mut call, &[&from_engine[..at], &from_engine[at..]]);
        assert_eq!(out, as_today, "cut at {at}");
    }
    let (mut call, _) = a_call(&live, STREAMED);
    let single: Vec<&[u8]> = from_engine.chunks(1).collect();
    assert_eq!(passed(&mut call, &single), as_today, "byte by byte");
}

#[test]
fn an_answer_that_ends_in_the_middle_of_a_line_is_passed_on_to_its_last_byte() {
    let live = a_live();
    let (mut call, _) = a_call(&live, STREAMED);
    let cut: &[u8] = b"data: {\"choices\":[{\"delta\":{\"cont";
    assert!(call.feed(&Bytes::from_static(cut)).is_empty());
    assert!(call.holds());
    assert_eq!(call.rest(), cut);
    assert!(!call.holds());
    // Not so for one of the gate's own events.
    let (mut call, _) = a_call(&live, STREAMED);
    let event = progress_event(5000);
    assert!(passed(&mut call, &[&event.as_bytes()[..event.len() - 5]]).is_empty());
}

#[test]
fn a_client_that_asks_for_progress_itself_gets_it() {
    let live = a_live();
    for asks in [
        r#"{"stream":true,"return_progress":true}"#,
        r#"{"stream":true,"return_progress":false}"#,
        r#"{"stream":true,"return_progress":null}"#,
        r#"{"stream":true,"return_progres\u0073":true}"#,
    ] {
        let (mut call, sent) = a_call(&live, asks);
        assert_eq!(sent, asks);
        assert!(!call.strips());
        let answer = an_answer(true).into_bytes();
        assert_eq!(passed(&mut call, &[&answer]), answer);
        let view = guard(&call.turn.as_ref().unwrap().track.view);
        assert_eq!(
            view.read.as_ref().unwrap().done,
            9000,
            "and the feed reads along"
        );
    }
}

#[test]
fn only_a_streamed_followed_request_is_changed_and_only_by_one_field() {
    let live = a_live();
    let (_, sent) = a_call(
        &live,
        "{ \"b\": 1, \"stream\": true, \"a\": {\"z\":1,\"b\":\"}\"} }\n",
    );
    assert_eq!(
        sent,
        "{ \"b\": 1, \"stream\": true, \"a\": {\"z\":1,\"b\":\"}\"} ,\"return_progress\":true}\n"
    );
    for same in [
        r#"{"model":"m"}"#,
        r#"{"stream":false}"#,
        r#"{"stream":null}"#,
        r#"{"stream":1}"#,
        r#"{"stream":false,"stream":true}"#,
        "[]",
        "not json",
        "",
    ] {
        assert_eq!(a_call(&live, same).1, same);
    }
    // Text that speaks of the field does not count as asking.
    let text = r#"{"stream":true,"messages":[{"content":"\"return_progress\""}]}"#;
    assert_ne!(a_call(&live, text).1, text);
    let sched = Scheduler::new(inference_admission::Config::default());
    let mut nobody = live.run(&sched, "m", Priority::User, None);
    assert_eq!(nobody.ask(Bytes::from(STREAMED), false), STREAMED);
    let turn = live.turn(Lane::User, &headers("s"), None, false);
    let mut session = live.run(&sched, "m", Priority::User, turn);
    assert_eq!(session.ask(Bytes::from(STREAMED), true), STREAMED);
}

#[test]
fn a_silent_client_still_gets_the_engines_keep_alive() {
    let live = a_live();
    let event = Bytes::from(progress_event(5000));
    let (mut call, _) = a_call(&live, STREAMED);
    assert_eq!(call.ping, Some(Duration::from_secs(30)));
    assert!(call.feed(&event).is_empty(), "not before its time");
    call.ping = Some(Duration::from_millis(30));
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(call.feed(&event), ":\n\n");
    assert!(call.feed(&event).is_empty(), "then the time starts again");
    // As the client set it.
    let (call, _) = a_call(&live, r#"{"stream":true,"sse_ping_interval":7}"#);
    assert_eq!(call.ping, Some(Duration::from_secs(7)));
    let (call, _) = a_call(&live, r#"{"stream":true,"sse_ping_interval":-1}"#);
    assert_eq!(call.ping, None);
}

#[test]
fn a_piece_of_the_answer_beside_progress_is_kept() {
    let live = a_live();
    let (mut call, _) = a_call(&live, STREAMED);
    let both = b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}],\"prompt_progress\":{\"total\":2,\"cache\":0,\"processed\":2,\"time_ms\":1},\"id\":\"i\"}\n\n";
    assert_eq!(
        passed(&mut call, &[both]),
        b"data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}],\"id\":\"i\"}\n\n"
    );
}

#[test]
fn a_line_too_long_to_hold_passes_unread() {
    let live = a_live();
    let (mut call, _) = a_call(&live, STREAMED);
    let long = format!("data: {}\n\ndata: [DONE]\n\n", "x".repeat(MAX_READ + 10));
    let pieces: Vec<&[u8]> = long.as_bytes().chunks(100_000).collect();
    let mut out = Vec::new();
    for piece in pieces {
        out.extend_from_slice(&call.feed(&Bytes::copy_from_slice(piece)));
        if let Tap::Stream(lines) = &call.tap {
            assert!(lines.line.len() <= MAX_READ);
        }
    }
    assert_eq!(out, long.as_bytes());
    assert_eq!(call.ended, Some("finished"), "and what follows is read");
}

fn reading(total: u64, kept: u64, steps: &[(u64, u64)]) -> Read {
    let mut read = Read::default();
    for (at, done) in steps {
        read.step(
            *at,
            Progress {
                total,
                kept,
                done: *done,
                ms: *at,
                why: None,
            },
        );
    }
    read
}

#[test]
fn reading_counts_only_what_is_read_now() {
    // The example of the agreed shape: 45 percent, not 51.
    let read = reading(180_960, 20_480, &[(0, 20_480), (140_000, 92_160)]);
    let shown = read.json(false);
    assert_eq!(shown["pct"], 45);
    assert_eq!(shown["tokPerS"], 512);
    assert_eq!(shown["leftS"], 174);
    assert_eq!(
        (&shown["total"], &shown["kept"]),
        (&json!(180_960), &json!(20_480))
    );
    assert_eq!(shown["done"], 92_160);
    // The speed is that of the last seconds.
    let slower = reading(
        100_000,
        0,
        &[(0, 0), (10_000, 50_000), (40_000, 53_000), (50_000, 54_000)],
    );
    assert_eq!(slower.json(false)["tokPerS"], 100);
    assert_eq!(slower.json(false)["leftS"], 460);
    assert!(slower.steps.len() <= 3);
}

#[test]
fn reading_at_its_edges() {
    let start = reading(50_000, 0, &[(5, 0)]).json(false);
    assert_eq!((&start["pct"], &start["leftS"]), (&json!(0), &Value::Null));
    assert_eq!(start["tokPerS"], Value::Null);
    assert_eq!(reading(100_000, 0, &[(9, 99_999)]).json(false)["pct"], 99);
    let end = reading(100, 0, &[(9, 100)]).json(false);
    assert_eq!((&end["pct"], &end["leftS"]), (&json!(100), &json!(0)));
    // Nothing to read at all, and numbers that make no sense.
    assert_eq!(reading(0, 0, &[(0, 0)]).json(false)["pct"], 100);
    let odd = reading(10, 90, &[(1, 500), (1, 3)]);
    assert_eq!((odd.kept, odd.done), (10, 10));
}

#[test]
fn how_much_is_read_anew_and_why() {
    let anew = |total, kept, woke| {
        let shown = reading(total, kept, &[(0, kept)]).json(woke);
        (
            shown["anew"].as_str().unwrap().to_owned(),
            shown["why"].as_str().map(str::to_owned),
        )
    };
    let is = |a: &str, why: Option<&str>| (a.to_owned(), why.map(str::to_owned));
    assert_eq!(anew(180_000, 178_000, true), is("no", None));
    assert_eq!(anew(180_000, 162_000, false), is("no", None));
    assert_eq!(anew(5_000, 3_000, false), is("no", None));
    assert_eq!(anew(180_960, 20_480, false), is("partly", Some("unknown")));
    assert_eq!(anew(180_000, 100_000, true), is("partly", Some("slept")));
    assert_eq!(anew(180_000, 17_999, false), is("all", Some("unknown")));
    assert_eq!(anew(180_000, 0, true), is("all", Some("slept")));
}

#[test]
fn the_engine_may_know_why() {
    let why = |kept: u64, word: &Value, woke| {
        let line = json!({ "choices": [], "prompt_progress":
            { "total": 180_000, "cache": kept, "processed": kept, "time_ms": 1, "why": word } });
        let said = read_payload(line.to_string().as_bytes());
        let mut read = Read::default();
        read.step(0, said.progress.unwrap());
        read.json(woke)["why"].as_str().map(str::to_owned)
    };
    for (word, awake, woke) in [
        (json!("pushed_out"), "pushed_out", "pushed_out"),
        (json!("no_match"), "no_match", "slept"),
        (json!("slept"), "slept", "slept"),
        // Not one of the agreed words: as if it had said nothing.
        (json!("unknown"), "unknown", "slept"),
        (json!("Pushed_out"), "unknown", "slept"),
        (json!("pushed_out "), "unknown", "slept"),
        (json!("a word of tomorrow"), "unknown", "slept"),
        (json!(""), "unknown", "slept"),
        (json!(null), "unknown", "slept"),
        (json!(7), "unknown", "slept"),
        (json!(["no_match"]), "unknown", "slept"),
        (json!({ "no_match": true }), "unknown", "slept"),
    ] {
        assert_eq!(why(0, &word, false).as_deref(), Some(awake), "{word}");
        assert_eq!(why(0, &word, true).as_deref(), Some(woke), "{word}");
        // Almost all kept: there is nothing to explain.
        assert_eq!(why(178_000, &word, false), None, "{word}");
    }
}

#[test]
fn the_speed_of_writing_is_that_of_the_last_three_seconds() {
    let mut write = Write {
        from: 1_000,
        ..Write::default()
    };
    write.token(1_000, true);
    assert_eq!(
        write.json(1_400)["tokPerS"],
        Value::Null,
        "too early to say"
    );
    assert_eq!(write.json(1_400)["thinking"], true);
    for at in (1_100..11_000).step_by(100) {
        write.token(at, false);
        write.token(at + 5, false);
    }
    let shown = write.json(11_000);
    assert_eq!(shown["tokens"], 199);
    assert_eq!(shown["thinking"], false);
    assert_eq!(shown["tokPerS"], 20.0);
    assert!(write.recent.len() <= 32, "{}", write.recent.len());
    assert_eq!(write.json(20_000)["tokPerS"], 0.0, "it stands still");
}

#[test]
fn what_an_error_of_the_engine_means() {
    let of = |status: u64, body: Value| {
        let end = End::of_engine(status, body.get("error"));
        (end.why, end.retry, end.phase())
    };
    assert_eq!(
        of(
            400,
            json!({"error": {"code": 400, "type": "exceed_context_size_error", "message": "x"}})
        ),
        ("too_long", false, Phase::Failed)
    );
    let guard = "The shared KV cache is full and another session has priority, retry later.";
    assert_eq!(
        of(
            503,
            json!({"error": {"code": 503, "type": "unavailable_error", "message": guard}})
        ),
        ("made_room", true, Phase::Stopped)
    );
    assert_eq!(
        of(
            503,
            json!({"error": {"code": 503, "type": "unavailable_error", "message": "Loading model"}})
        ),
        ("engine_error", true, Phase::Failed)
    );
    assert_eq!(of(400, json!({})), ("engine_error", false, Phase::Failed));
    assert_eq!(of(500, json!({})), ("engine_error", true, Phase::Failed));
}

#[test]
fn what_a_refusal_means() {
    let of = |r| {
        let end = End::of_refusal(r);
        assert_eq!(end.phase(), Phase::Failed);
        (end.why, end.retry)
    };
    for busy in [
        Refusal::QueueFull,
        Refusal::QueueTimeout,
        Refusal::GateBusy,
        Refusal::EngineBusy,
    ] {
        assert_eq!(of(busy), ("queue_full", true));
    }
    assert_eq!(of(Refusal::MaintenanceHeld), ("held", true));
    assert_eq!(of(Refusal::EngineUnavailable), ("engine_error", true));
    assert_eq!(of(Refusal::ModelNotFound), ("engine_error", false));
}

#[test]
fn tickets_are_bounded_and_a_full_book_never_loses_a_running_one() {
    let live = Live::new(
        LiveStatus {
            tickets: 2,
            ..LiveStatus::default()
        },
        Instant::now(),
    );
    let turn = |name: &str| live.turn(Lane::User, &headers(name), None, false);
    let mut a = turn("a").unwrap();
    let _b = turn("b").unwrap();
    assert!(turn("c").is_none(), "both still run");
    a.finish(End::new("finished", false));
    let _c = turn("c").unwrap();
    assert_eq!(guard(&live.tracks).len(), 2);
    assert!(live.find(key_of(Lane::User, &headers("a"))).is_none());
    assert!(live.find(key_of(Lane::User, &headers("b"))).is_some());
    assert!(turn("b").is_some(), "a known one is no new one");
}

#[test]
fn a_ticket_belongs_to_the_lane_that_sent_it() {
    let live = a_live();
    let _turn = live.turn(Lane::User, &headers("t"), None, false).unwrap();
    assert!(live.find(key_of(Lane::User, &headers("t"))).is_some());
    for other in [Lane::Agent, Lane::HermesAgent, Lane::Unproven] {
        assert!(live.find(key_of(other, &headers("t"))).is_none());
    }
    assert!(live
        .turn(Lane::Unproven, &headers("t"), None, false)
        .is_none());
    assert!(live
        .turn(Lane::User, &headers("a b"), None, false)
        .is_none());
    assert!(live
        .turn(Lane::User, &headers(&"x".repeat(65)), None, false)
        .is_none());
}

#[test]
fn the_newest_request_of_a_ticket_counts() {
    let live = a_live();
    let mut old = live.turn(Lane::User, &headers("t"), None, false).unwrap();
    let new = live.turn(Lane::User, &headers("t"), None, false).unwrap();
    assert!(Arc::ptr_eq(&old.track, &new.track));
    old.finish(End::new("finished", false));
    let view = guard(&new.track.view);
    assert_eq!((view.call, view.phase, view.end), (2, Phase::Waiting, None));
}

#[test]
fn the_next_load_is_estimated_from_the_last_ones_of_its_kind() {
    let mut runs = Runs::default();
    let run = |asleep| Run {
        model: "m".into(),
        class: Priority::User,
        phase: Phase::Loading,
        since: 0,
        asleep,
        started: false,
        chat: true,
        turn: None,
    };
    assert_eq!(runs.load_left(&run(true), 0), None, "never seen one");
    for (id, ms) in [(1, 8_000), (2, 12_000)] {
        runs.map.insert(id, run(true));
        runs.advance(id, Phase::Reading, ms);
    }
    assert_eq!(runs.load_left(&run(true), 4_000), Some(6));
    assert_eq!(
        runs.load_left(&run(true), 11_000),
        None,
        "longer than usual"
    );
    assert_eq!(runs.load_left(&run(false), 0), None, "another kind of load");
    for id in 0..40 {
        runs.map.insert(id, run(true));
        runs.advance(id, Phase::Reading, 1);
    }
    assert_eq!(runs.loads.len(), LOADS);
}
