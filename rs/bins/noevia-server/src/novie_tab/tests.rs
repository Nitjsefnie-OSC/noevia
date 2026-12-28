//! The parts that need no running app: the settings, what `ssh` is told, and what is accepted from the door and from a
//! page. The rest is in tests/suite_2/novie_tab.rs, against the made-up door.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::door::{ssh_arguments, Code, Event, Lines, Options, Purpose};
use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;

const EXAMPLES: &str = include_str!("../../../../contracts/novie-door/examples.v1.json");
const RIGHT_KEY: &str = "-----BEGIN OPENSSH PRIVATE KEY-----\nmade up\n";
const RIGHT_HOST: &str =
    "novie-door ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMadeUpMadeUpMadeUpMadeUpMadeUpMadeUp00\n";

fn file(dir: &Path, name: &str, text: &str, mode: u32) -> String {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    p.display().to_string()
}

fn good(dir: &Path) -> HashMap<&'static str, String> {
    HashMap::from([
        (ENABLE_ENV, "1".into()),
        (ACCOUNT_ENV, "account-1".into()),
        (DOOR_ENV, "novie@127.0.0.1:22".into()),
        (KEY_FILE_ENV, file(dir, "key", RIGHT_KEY, 0o400)),
        (HOST_KEY_FILE_ENV, file(dir, "host", RIGHT_HOST, 0o444)),
    ])
}

fn read(env: &HashMap<&str, String>) -> Result<Option<Settings>, String> {
    Settings::read(|k| env.get(k).cloned())
}

#[test]
fn off_by_default_and_complete_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let env = good(dir.path());
    let s = read(&env).unwrap().unwrap();
    assert!(s.is_for("account-1") && !s.is_for("account-2") && !s.is_for(""));
    assert_eq!(format!("{s:?}"), "novie_tab::Settings(..)");
    assert_eq!(s.silence, Duration::from_secs(45));
    assert!(read(&HashMap::new()).unwrap().is_none());
    for off in ["", "0", " "] {
        let mut env = env.clone();
        env.insert(ENABLE_ENV, off.into());
        assert!(read(&env).unwrap().is_none());
    }
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(dir.path().join("key"), &link).unwrap();
    let missing = dir.path().join("missing").display().to_string();
    let bad = [
        (ENABLE_ENV, "true".to_owned()),
        (ACCOUNT_ENV, String::new()),
        (DOOR_ENV, String::new()),
        (DOOR_ENV, "127.0.0.1:22".into()),
        (DOOR_ENV, "novie@localhost:22".into()),
        (DOOR_ENV, "novie@1.1.1.1:22".into()),
        (DOOR_ENV, "novie@127.0.0.1:0".into()),
        (DOOR_ENV, "novie@127.0.0.1".into()),
        (DOOR_ENV, "-oProxyCommand=x@127.0.0.1:22".into()),
        (DOOR_ENV, "a b@127.0.0.1:22".into()),
        (DOOR_ENV, "@127.0.0.1:22".into()),
        (KEY_FILE_ENV, String::new()),
        (KEY_FILE_ENV, "relative".into()),
        (KEY_FILE_ENV, missing.clone()),
        (KEY_FILE_ENV, dir.path().display().to_string()),
        (KEY_FILE_ENV, link.display().to_string()),
        (KEY_FILE_ENV, file(dir.path(), "group", RIGHT_KEY, 0o440)),
        (KEY_FILE_ENV, file(dir.path(), "all", RIGHT_KEY, 0o404)),
        (
            KEY_FILE_ENV,
            file(dir.path(), "other", "-----BEGIN SECRET", 0o400),
        ),
        (
            KEY_FILE_ENV,
            file(dir.path(), "public", "ssh-ed25519 SECRET", 0o400),
        ),
        (KEY_FILE_ENV, file(dir.path(), "a b", RIGHT_KEY, 0o400)),
        (KEY_FILE_ENV, file(dir.path(), "a%h", RIGHT_KEY, 0o400)),
        (HOST_KEY_FILE_ENV, String::new()),
        (HOST_KEY_FILE_ENV, missing),
        (
            HOST_KEY_FILE_ENV,
            file(dir.path(), "loose", RIGHT_HOST, 0o464),
        ),
        (
            HOST_KEY_FILE_ENV,
            file(
                dir.path(),
                "two",
                &format!("{RIGHT_HOST}{RIGHT_HOST}"),
                0o444,
            ),
        ),
        (
            HOST_KEY_FILE_ENV,
            file(
                dir.path(),
                "any",
                &RIGHT_HOST.replace("novie-door", "*"),
                0o444,
            ),
        ),
        (
            HOST_KEY_FILE_ENV,
            file(dir.path(), "ca", "@cert-authority * ssh-ed25519 A", 0o444),
        ),
        (SILENCE_ENV, "45001".into()),
        (SILENCE_ENV, "99".into()),
    ];
    for (name, value) in bad {
        let mut env = env.clone();
        env.insert(name, value.clone());
        let why = read(&env).unwrap_err();
        assert!(
            why.starts_with(&format!("{name}:")),
            "{name}={value}: {why}"
        );
        assert!(!why.contains("SECRET"), "{why}");
    }
}

/// The whole of what `ssh` is told. A change here is a change of what the app's key is used for.
#[test]
fn ssh_gets_no_command_no_forwarding_and_one_host_key() {
    let dir = tempfile::tempdir().unwrap();
    let env = good(dir.path());
    let s = read(&env).unwrap().unwrap();
    let args = ssh_arguments(&s);
    let want = format!(
        "-F none -T -a -x -o BatchMode=yes -o IdentitiesOnly=yes -o IdentityAgent=none \
         -o PreferredAuthentications=publickey -o StrictHostKeyChecking=yes -o HostKeyAlias=novie-door \
         -o UserKnownHostsFile={} -o GlobalKnownHostsFile=/dev/null -o HostKeyAlgorithms=ssh-ed25519 \
         -o UpdateHostKeys=no -o ClearAllForwardings=yes -o PermitLocalCommand=no -o ControlMaster=no \
         -o ControlPath=none -o ConnectTimeout=5 -o ServerAliveInterval=15 -o ServerAliveCountMax=2 \
         -o LogLevel=QUIET -i {} -l novie -p 22 -- 127.0.0.1",
        env[HOST_KEY_FILE_ENV], env[KEY_FILE_ENV]
    );
    assert_eq!(args.join(" "), want);
    // Nothing of a message is ever an argument, where other processes could read it.
    assert_eq!(args.last().map(String::as_str), Some("127.0.0.1"));
}

fn speaking(dir: &Path) -> HashMap<&'static str, String> {
    let mut env = good(dir);
    env.extend([
        (hear::ENABLE_ENV, "1".into()),
        (hear::AT_ENV, "novie-hear@127.0.0.1:22".into()),
        (hear::KEY_FILE_ENV, file(dir, "ear", RIGHT_KEY, 0o400)),
        (
            hear::HOST_KEY_FILE_ENV,
            file(
                dir,
                "ear-host",
                &RIGHT_HOST.replace("novie-door", "novie-hear"),
                0o444,
            ),
        ),
    ]);
    env
}

#[test]
fn speaking_is_off_by_default_and_has_a_key_and_an_account_of_its_own() {
    let plain = tempfile::tempdir().unwrap();
    assert!(!read(&good(plain.path())).unwrap().unwrap().hears());
    let dir = tempfile::tempdir().unwrap();
    let env = speaking(dir.path());
    assert!(read(&env).unwrap().unwrap().hears());
    for off in ["", "0", " "] {
        let mut env = env.clone();
        env.insert(hear::ENABLE_ENV, off.into());
        assert!(!read(&env).unwrap().unwrap().hears());
    }
    for (name, wrong) in [
        (hear::ENABLE_ENV, "yes".to_owned()),
        (hear::AT_ENV, String::new()),
        (hear::AT_ENV, "novie-hear@listener.example:22".into()),
        (hear::AT_ENV, "novie-hear@8.8.8.8:22".into()),
        // Her door's account, her door's key, her door's name for the host.
        (hear::AT_ENV, env[DOOR_ENV].clone()),
        (hear::KEY_FILE_ENV, env[KEY_FILE_ENV].clone()),
        (hear::KEY_FILE_ENV, String::new()),
        (hear::HOST_KEY_FILE_ENV, env[HOST_KEY_FILE_ENV].clone()),
        (hear::WAIT_ENV, "60001".into()),
        (hear::ARRIVES_ENV, "130001".into()),
    ] {
        let mut env = env.clone();
        env.insert(name, wrong.clone());
        let why = read(&env).unwrap_err();
        assert!(why.starts_with(name), "{name}={wrong}: {why}");
        assert!(!why.contains("BEGIN"), "{why}");
    }
    // Without her tab there is no box to speak into.
    let mut env = env;
    env.insert(ENABLE_ENV, "0".into());
    assert!(read(&env).unwrap().is_none());
}

#[test]
fn the_line_to_the_listening_service_is_as_narrow_as_hers() {
    let dir = tempfile::tempdir().unwrap();
    let env = speaking(dir.path());
    let s = read(&env).unwrap().unwrap();
    let hers = ssh_arguments(&s).join(" ");
    let ear = s.hear.as_ref().unwrap().arguments().join(" ");
    let same = ear
        .replace(&env[hear::HOST_KEY_FILE_ENV], &env[HOST_KEY_FILE_ENV])
        .replace(&env[hear::KEY_FILE_ENV], &env[KEY_FILE_ENV])
        .replace("HostKeyAlias=novie-hear", "HostKeyAlias=novie-door")
        .replace("-l novie-hear ", "-l novie ");
    assert_eq!(same, hers);
}

fn lines(id: &str, text: &str) -> Lines<&'static [u8]> {
    Lines::new(
        Box::leak(text.to_owned().into_boxed_str()).as_bytes(),
        id.to_owned(),
    )
}

async fn all(id: &str, text: &str) -> (Vec<Event>, Option<&'static str>) {
    let (mut lines, mut got) = (lines(id, text), Vec::new());
    loop {
        match lines.next(Duration::from_millis(200)).await {
            Ok(event) => {
                let last = event.is_last();
                got.push(event);
                if last {
                    return (got, None);
                }
            }
            Err(why) => return (got, Some(why.word())),
        }
    }
}

/// Every example line of the agreed format is understood, and what a page is told of it loses nothing it needs.
#[tokio::test]
async fn the_examples_of_the_format_are_understood() {
    let file: Value = serde_json::from_str(EXAMPLES).unwrap();
    assert_eq!(file["version"], json!(1));
    for exchange in file["exchanges"].as_array().unwrap() {
        let name = &exchange["name"];
        let id = exchange["request"]["id"].as_str().unwrap();
        let mut fields = exchange["request"].clone();
        let what: &'static str = match fields["do"].as_str().unwrap() {
            "unlock" => "unlock",
            "send" => "send",
            "stop" => "stop",
            "approval" => "approval",
            "history" => "history",
            "seen" => "seen",
            "drop" => "drop",
            "file" => "file",
            "picture" => "picture",
            "add_key" => "add_key",
            "things" => "things",
            "thing" => "thing",
            "thing-set" => "thing-set",
            "thing-back" => "thing-back",
            other => {
                assert_eq!(other, "status");
                "status"
            }
        };
        for own in ["v", "id", "do"] {
            fields.as_object_mut().unwrap().remove(own);
        }
        assert_eq!(
            Ask::with_id(id.into(), what, fields).body(),
            exchange["request"],
            "{name}"
        );
        let answer = exchange["answer"].as_array().unwrap();
        let text: String = answer.iter().map(|l| format!("{l}\n")).collect();
        let (events, broken) = all(id, &text).await;
        assert_eq!((events.len(), broken), (answer.len(), None), "{name}");
        if what == "send" {
            for (event, line) in events.iter().zip(answer) {
                let mut line = line.clone();
                for own in ["v", "id", "n"] {
                    line.as_object_mut().unwrap().remove(own);
                }
                assert_eq!(event.for_page().unwrap(), line);
            }
        }
    }
    let more = file["also_in_a_send"].as_array().unwrap();
    let id = more[0]["id"].as_str().unwrap();
    for line in more {
        let alone = json!({"n": 0});
        let mut whole = line.clone();
        whole["n"] = alone["n"].clone();
        let (events, _) = all(id, &format!("{whole}\n")).await;
        let mut want = line.clone();
        for own in ["v", "id", "n"] {
            want.as_object_mut().unwrap().remove(own);
        }
        assert_eq!(events[0].for_page().unwrap(), want);
    }
    // Every reason there is; an answer without one is an older door's, and nothing of it is lost.
    let page = |line: &Value| {
        let text = format!("{line}\n");
        async move { all(id, &text).await.0[0].for_page().unwrap() }
    };
    let mut reasons = Vec::new();
    for line in file["why_a_reply_failed"].as_array().unwrap() {
        let told = page(line).await;
        assert_eq!(told["code"], line["code"]);
        reasons.push(told["code"].as_str().unwrap().to_owned());
    }
    assert_eq!(
        reasons,
        ["kept", "away", "model", "limit", "too_long", "door", "failed"]
    );
    for (line, code) in file["from_an_older_door"]
        .as_array()
        .unwrap()
        .iter()
        .zip([Value::Null, json!("failed")])
    {
        let mut want = line.clone();
        for own in ["v", "id", "n"] {
            want.as_object_mut().unwrap().remove(own);
        }
        want["code"] = code;
        want["steps"] = Value::Null;
        want["seconds"] = Value::Null;
        want["shown"] = json!([]);
        assert_eq!(page(line).await, want);
    }
    let mut words = Vec::new();
    for line in file["errors"].as_array().unwrap() {
        let (events, _) = all(id, &format!("{line}\n")).await;
        let Event::Error {
            code, retry_after, ..
        } = &events[0]
        else {
            unreachable!("{line}")
        };
        assert_eq!(json!(code.word()), line["code"]);
        assert_eq!(json!(retry_after), line["retry_after"]);
        assert_eq!(events[0].for_page().unwrap()["left"], line["left"]);
        assert_eq!(events[0].for_page().unwrap()["run"], line["run"]);
        words.push(code.word());
    }
    assert_eq!(words.len(), 21);
}

/// The worked values of the format, and nothing but the five known fields.
#[test]
fn his_passkey_never_signs_the_doors_own_bytes() {
    let file: Value = serde_json::from_str(EXAMPLES).unwrap();
    let options = |challenge: &str| -> Options {
        serde_json::from_value(json!({"challenge": challenge, "rpId": "app.example", "userVerification": "required",
            "allowCredentials": [{"type": "public-key", "id": "k", "transports": ["usb"]}], "timeout": 120_000,
            "extensions": {"appid": "https://elsewhere.invalid"}, "hints": ["MARKER"]}))
        .unwrap()
    };
    let rows = file["what_his_passkey_signs"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (row, (name, pressed)) in rows.iter().zip([
        ("unlock", Purpose::Unlock),
        ("once", Purpose::Once),
        ("add-key", Purpose::AddKey),
    ]) {
        assert_eq!(row["for"], name);
        let door = row["door"].as_str().unwrap();
        assert_eq!(
            options(door).for_browser(pressed, "app.example").unwrap(),
            json!({"challenge": row["browser"], "rpId": "app.example", "userVerification": "required",
                "allowCredentials": [{"type": "public-key", "id": "k"}], "timeout": 120_000})
        );
    }
    let b64 = |n: usize| URL_SAFE_NO_PAD.encode(vec![7u8; n]);
    assert!(options(&b64(32))
        .for_browser(Purpose::Once, "app.example")
        .is_some());
    for own in ["elsewhere.example", "example", "APP.example", ""] {
        assert!(options(&b64(32)).for_browser(Purpose::Once, own).is_none());
    }
    let padded = format!("{}=", b64(32));
    for wrong in ["", "made up!", &b64(31), &b64(33), &b64(64), &padded] {
        let refused = options(wrong)
            .for_browser(Purpose::Unlock, "app.example")
            .is_none();
        assert!(refused, "{wrong}");
    }
}

/// What the door is not supposed to send reaches nobody, and a line that is not this answer's ends it.
#[tokio::test]
async fn only_whole_lines_of_this_answer_in_order() {
    let l = |n: u64, rest: &str| format!("{{\"v\":1,\"id\":\"me\",\"n\":{n},{rest}}}\n");
    let end = |n| l(n, "\"event\":\"end\"");
    let text = l(0, "\"event\":\"text\",\"add\":\"Hm.\"");

    let (events, broken) = all(
        "me",
        &[
            l(
                0,
                "\"event\":\"text\",\"add\":\"Hm.\",\"messages\":[\"MARKER\"]",
            ),
            l(1, "\"event\":\"session_meta\",\"text\":\"MARKER\""),
            l(
                2,
                "\"event\":\"tool\",\"name\":\"t\",\"state\":\"started\",\"args\":\"MARKER\"",
            ),
            end(3),
        ]
        .concat(),
    )
    .await;
    let told: Vec<Value> = events.iter().filter_map(Event::for_page).collect();
    assert_eq!(broken, None);
    assert_eq!(
        told,
        [
            json!({"event": "text", "add": "Hm."}),
            json!({"event": "tool", "name": "t", "state": "started"}),
            json!({"event": "end"})
        ]
    );

    // Anything that is not part of an answer in progress has no form for the page, the pass least of all.
    for quiet in [
        "\"event\":\"unlocked\",\"pass\":\"p_made-up-pass-made-up\",\"until\":\"2026-12-24T14:00:00Z\"",
        "\"event\":\"state\",\"unlocked\":true",
        "\"event\":\"message\",\"message\":\"m\",\"at\":\"2026-12-24T14:00:00Z\",\"who\":\"him\",\"text\":\"MARKER\",\"cut\":false,\"pictures\":0",
    ] {
        let (events, _) = all("me", &l(0, quiet)).await;
        assert!(events[0].for_page().is_none(), "{quiet}");
    }

    for (name, answer, why) in [
        ("breaks off", text.clone(), "lost"),
        ("breaks off in a line", format!("{text}{{\"v\":1"), "lost"),
        ("nothing at all", String::new(), "lost"),
        (
            "a newer format",
            text.replace("\"v\":1", "\"v\":2"),
            "update",
        ),
        ("somebody else's", text.replace("me", "you"), "door_failed"),
        (
            "a line is missing",
            format!("{text}{}", end(2)),
            "door_failed",
        ),
        ("not JSON", "Hello\n".into(), "door_failed"),
        (
            "a wrong type",
            l(0, "\"event\":\"text\",\"add\":7"),
            "door_failed",
        ),
        (
            "an id that is no id",
            l(0, "\"event\":\"accepted\",\"run\":\"../x\""),
            "door_failed",
        ),
        (
            "a third choice",
            l(
                0,
                "\"event\":\"answered\",\"request\":\"a\",\"choice\":\"always\"",
            ),
            "door_failed",
        ),
    ] {
        assert_eq!(all("me", &answer).await.1, Some(why), "{name}");
    }
    // A code from a later version is a door that failed, not a line that broke.
    let (events, _) = all("me", &l(0, "\"event\":\"error\",\"code\":\"moonstruck\"")).await;
    assert!(matches!(
        events[0],
        Event::Error {
            code: Code::DoorFailed,
            ..
        }
    ));

    let endless = [b"{".as_slice(), &vec![b' '; 5 * 1024 * 1024]].concat();
    let mut far_too_long = Lines::new(&*Box::leak(endless.into_boxed_slice()), "me".into());
    let why = far_too_long.next(Duration::from_secs(5)).await;
    assert!(matches!(why, Err(Refusal::Odd)));
}

/// What she does is a passing line of foreign words: a closed list of fields, one short line each, nothing invisible.
/// It is never worth her answer, so one that is wrong is left out and the answer goes on.
#[tokio::test]
async fn a_step_is_a_short_plain_line_or_nothing() {
    let good = json!({"v": 1, "id": "me", "n": 0, "event": "step", "step": "s_1", "kind": "terminal", "title": "Running a command",
        "detail": "ls photos", "since": 1_798_120_800_000u64, "state": "started"});
    let with = |field: &str, value: Value| {
        let mut v = good.clone();
        v[field] = value;
        v
    };
    let told = |line: Value| async move {
        let end = json!({"v": 1, "id": "me", "n": 1, "event": "end"});
        let (events, broken) = all("me", &format!("{line}\n{end}\n")).await;
        assert_eq!(broken, None, "{line}");
        let mut told: Vec<Value> = events.iter().filter_map(Event::for_page).collect();
        assert_eq!(told.pop().unwrap()["event"], "end", "{line}");
        told.pop()
    };
    let mut extra = good.clone();
    for (name, value) in [
        ("output", json!("MARKER")),
        ("args", json!({"command": "MARKER"})),
        ("preview", json!("MARKER")),
    ] {
        extra[name] = value;
    }
    assert_eq!(
        told(extra).await.unwrap(),
        json!({"event": "step", "step": "s_1", "kind": "terminal", "title": "Running a command", "detail": "ls photos",
            "since": 1_798_120_800_000u64, "state": "started"})
    );
    // A kind of a later version still says what it is.
    let later = told(with("kind", json!("juggling"))).await.unwrap();
    assert_eq!(
        (&later["kind"], &later["title"]),
        (&json!("tool"), &json!("Running a command"))
    );
    for (field, most) in [("title", 40), ("detail", 60)] {
        let exact = "ü".repeat(most);
        let kept = told(with(field, json!(exact))).await.unwrap();
        assert_eq!(kept[field], json!(exact));
        let long = told(with(field, json!("ü".repeat(5000)))).await.unwrap();
        assert_eq!(long[field], json!(format!("{}…", "ü".repeat(most - 1))));
        let foul = "a\u{202e}b\nc\u{0}d\u{2028}e\u{200b}f\u{e0041}\u{feff}g\u{2066}";
        let plain = told(with(field, json!(foul))).await.unwrap();
        assert_eq!(plain[field], json!("ab c d efg"), "{field}");
    }
    assert_eq!(
        told(with("detail", Value::Null)).await.unwrap()["detail"],
        Value::Null
    );
    for (field, value) in [
        ("step", json!("../x")),
        ("step", json!(null)),
        ("kind", json!(7)),
        ("title", json!(["a"])),
        ("title", json!(null)),
        ("detail", json!({"MARKER": 1})),
        ("since", json!(-1)),
        ("since", json!("now")),
        ("state", json!("paused")),
    ] {
        let line = with(field, value);
        assert!(told(line.clone()).await.is_none(), "{line}");
    }
}

/// The extras of a reply are extras: whatever stands in them, her answer arrives.
#[tokio::test]
async fn no_reason_and_no_number_costs_her_answer() {
    let reply = |result: &str, more: Value| {
        let mut v = json!({"v": 1, "id": "me", "n": 0, "event": "reply", "run": "r_1", "result": result, "text": "Hm.", "cut": false, "pictures": 0});
        for (k, value) in more.as_object().unwrap() {
            v[k] = value.clone();
        }
        async move { all("me", &format!("{v}\n")).await.0[0].for_page().unwrap() }
    };
    for unknown in [json!("moonstruck"), json!(7), json!(null), json!({"a": 1})] {
        let told = reply("failed", json!({"code": unknown})).await;
        assert_eq!(
            (&told["code"], &told["text"]),
            (&json!("failed"), &json!("Hm."))
        );
    }
    let told = reply(
        "completed",
        json!({"code": "kept", "steps": -1, "seconds": "long"}),
    )
    .await;
    assert_eq!(
        (
            &told["code"],
            &told["steps"],
            &told["seconds"],
            &told["text"]
        ),
        (&Value::Null, &Value::Null, &Value::Null, &json!("Hm."))
    );
    let told = reply("stopped", json!({"steps": 3, "seconds": 61})).await;
    assert_eq!((&told["steps"], &told["seconds"]), (&json!(3), &json!(61)));
}

#[tokio::test]
async fn silence_is_a_broken_line() {
    let (_open, quiet) = tokio::io::duplex(64);
    let mut lines = Lines::new(tokio::io::BufReader::new(quiet), "me".into());
    let since = Instant::now();
    let why = lines.next(Duration::from_millis(100)).await;
    assert!(matches!(why, Err(Refusal::Lost)));
    assert!(since.elapsed() >= Duration::from_millis(100));
}

/// A page can say this and no more: each field of the wider API is an error, not something left out quietly.
#[test]
fn a_page_can_say_nothing_else() {
    fn refused<T: serde::de::DeserializeOwned>(v: &Value) -> bool {
        serde_json::from_value::<T>(v.clone()).is_err()
    }
    let message = json!({"message_id": "x", "text": "hello"});
    assert!(!refused::<Send>(&message));
    let touch = json!({"id": "a", "rawId": "a", "type": "public-key", "response":
        {"clientDataJSON": "a", "authenticatorData": "a", "signature": "a", "userHandle": null}, "clientExtensionResults": {}});
    let answer = json!({"step": "answer", "challenge_id": "c_1", "credential": touch});
    assert!(!refused::<Unlock>(&answer) && !refused::<Unlock>(&json!({"step": "begin"})));
    let deny =
        json!({"step": "answer", "run": "r", "request": "a", "generation": 7, "choice": "deny"});
    assert!(!refused::<Approval>(&deny));
    for (name, value) in [
        ("model", json!("other")),
        ("provider", json!("other")),
        ("model_options", json!({})),
        ("system_message", json!("be someone else")),
        ("session_id", json!("another chat")),
        ("resolve_all", json!(true)),
        ("pass", json!("p_made-up-pass-made-up")),
        ("v", json!(1)),
        ("do", json!("status")),
    ] {
        let with = |v: &Value| {
            let mut v = v.clone();
            v[name] = value.clone();
            v
        };
        assert!(refused::<Send>(&with(&message)), "send {name}");
        assert!(refused::<Stop>(&with(&json!({"run": "r"}))), "stop {name}");
        assert!(refused::<Approval>(&with(&deny)), "approval {name}");
        for step in [
            json!({"step": "begin"}),
            json!({"step": "lock"}),
            answer.clone(),
        ] {
            assert!(refused::<Unlock>(&with(&step)), "unlock {name}");
        }
        let mut inside = answer.clone();
        inside["credential"][name] = value.clone();
        assert!(refused::<Unlock>(&inside), "credential {name}");
        let mut inside = answer.clone();
        inside["credential"]["response"][name] = value.clone();
        assert!(refused::<Unlock>(&inside), "response {name}");
    }
    for choice in ["always", "session", "ONCE", ""] {
        let mut v = deny.clone();
        v["choice"] = json!(choice);
        assert!(refused::<Approval>(&v), "{choice}");
    }
    for run in ["", "a/b", "r 1", &"r".repeat(65)] {
        assert!(refused::<Stop>(&json!({"run": run})), "{run}");
    }
}

/// The same for "Add this device". A page that names a public key itself is refused, and so is anything but six digits.
#[test]
fn a_page_can_not_name_a_key_or_guess_in_another_shape() {
    let reads = |v: &Value| serde_json::from_value::<key::Step>(v.clone()).is_ok();
    let made = json!({"id": "a", "rawId": "a", "type": "public-key",
        "response": {"clientDataJSON": "a", "attestationObject": "a"}});
    let ask = json!({"step": "ask", "token": "t", "credential": made, "name": "PC"});
    let touch = json!({"id": "a", "rawId": "a", "type": "public-key",
        "response": {"clientDataJSON": "a", "authenticatorData": "a", "signature": "a"}});
    let begin = json!({"step": "begin", "ask": "k_1", "number": "482913"});
    let answer =
        json!({"step": "answer", "ask": "k_1", "challenge_id": "c_1", "credential": touch});
    let all = [
        json!({"step": "can"}),
        json!({"step": "make"}),
        ask.clone(),
        json!({"step": "wait", "ask": "k_1"}),
        json!({"step": "drop", "ask": "k_1"}),
        begin.clone(),
        answer.clone(),
        json!({"step": "refuse", "ask": "k_1"}),
        json!({"step": "noted", "ask": "k_1"}),
    ];
    for good in &all {
        assert!(reads(good), "{good}");
        for name in [
            "key",
            "public",
            "public_key",
            "pass",
            "do",
            "id",
            "talk",
            "user",
        ] {
            let mut more = good.clone();
            more[name] = json!("x");
            assert!(!reads(&more), "{name} in {good}");
        }
    }
    for name in [
        "publicKey",
        "publicKeyAlgorithm",
        "authenticatorData",
        "transports",
    ] {
        let mut more = ask.clone();
        more["credential"]["response"][name] = json!("x");
        assert!(!reads(&more), "{name}");
    }
    let mut long = ask;
    long["credential"]["response"]["attestationObject"] = json!("a".repeat(8193));
    assert!(!reads(&long));
    for number in [
        json!("48291"),
        json!("4829133"),
        json!("482 913"),
        json!("48291a"),
        json!("٤٨٢٩١٣"),
        json!(482_913),
        Value::Null,
    ] {
        let mut wrong = begin.clone();
        wrong["number"] = number.clone();
        assert!(!reads(&wrong), "{number}");
    }
    let mut without = begin;
    without.as_object_mut().unwrap().remove("number");
    assert!(!reads(&without));
}

/// Her keys as a page gets them: never a number, a key or its id, and a name is one plain line.
#[test]
fn her_keys_are_told_without_the_number() {
    let told = |keys: Value| {
        let line = json!({"event": "state", "unlocked": true, "keys": keys});
        let Event::State { keys, .. } = serde_json::from_value(line).unwrap() else {
            unreachable!()
        };
        json!(keys)
    };
    let hand = json!({"ask": null, "name": null, "at": null, "noted": true});
    let good = json!({"most": 8, "asking": {"ask": "k_1", "name": "Windows PC", "since": "2026-12-31T15:00:00Z", "until": "2026-12-31T15:05:00Z"},
        "list": [{"ask": "k_2", "name": null, "at": "2026-12-30T15:01:12Z", "noted": false}, hand]});
    assert_eq!(told(good.clone()), good);
    let mut more = good.clone();
    more["number"] = json!("482913");
    more["asking"]["number"] = json!("482913");
    more["asking"]["key"] = json!({"id": "x", "public": "y"});
    more["list"][0]["id"] = json!("MARKER");
    assert_eq!(told(more), good);
    let mut turned = good.clone();
    turned["asking"]["name"] = json!(format!("PC\u{202e}\n{}", "x".repeat(60)));
    let name = told(turned)["asking"]["name"].as_str().unwrap().to_owned();
    assert!(
        name.starts_with("PC x") && name.chars().count() == 40,
        "{name}"
    );
    // A request that can't be read is none; the list of what opens her still counts.
    let mut odd = good.clone();
    odd["asking"] = json!({"ask": "not an id!"});
    assert_eq!(told(odd)["list"], good["list"]);
    for none in [Value::Null, json!("x"), json!({"most": 8})] {
        assert_eq!(told(none), Value::Null);
    }
}

/// What she is up to: closed lists and her own words as one plain line. What her door shouldn't have said goes no further.
/// "There is none" and "nobody can say" are two answers, and what can't be read is the second one.
#[test]
fn what_she_began_is_there_or_none_or_nobody_can_say() {
    let began = |more: Value| {
        let mut line = json!({"event": "state", "unlocked": true});
        for (k, v) in more.as_object().unwrap() {
            line[k] = v.clone();
        }
        let Event::State { began, chat, .. } = serde_json::from_value(line).unwrap() else {
            unreachable!()
        };
        (began.map(|b| json!(b)), json!(chat))
    };
    let good = json!({"message": "m_1", "at": "2026-12-28T10:12:07Z", "mark": "1798452727123", "seen": false});
    assert_eq!(began(json!({})), (None, Value::Null));
    assert_eq!(
        began(json!({"began": null})),
        (Some(Value::Null), Value::Null)
    );
    let mut more = good.clone();
    more["text"] = json!("MARKER");
    assert_eq!(
        began(json!({"began": more, "chat": "t_1"})),
        (Some(good.clone()), json!("t_1"))
    );
    for (field, bad) in [
        ("mark", json!("179845272712")),
        ("mark", json!("17984527271234")),
        ("mark", json!("179845272712x")),
        ("mark", json!(1798452727123u64)),
        ("message", json!("a b")),
        ("at", json!("yesterday")),
        ("seen", json!("no")),
    ] {
        let mut odd = good.clone();
        odd[field] = bad;
        assert_eq!(
            began(json!({"began": odd, "chat": "a/b"})),
            (None, Value::Null),
            "{field}"
        );
    }
}

#[test]
fn what_she_is_doing_says_only_what_belongs_to_it() {
    let doing = |v: Value| {
        let Event::State { doing, .. } =
            serde_json::from_value(json!({"event": "state", "unlocked": true, "doing": v}))
                .unwrap()
        else {
            unreachable!()
        };
        json!(doing.map(|d| d.told()))
    };
    let all = |kind: &str| json!({"kind": kind, "words": "Sorting\nyour photos", "done": 214, "of": 380, "since": 7, "step": "looking", "where": "t3", "thread": "Photos", "what": "MARKER"});
    let line = |kind: &str, over: Value| {
        let mut v = json!({"kind": kind, "words": null, "done": null, "of": null, "since": null, "step": null, "where": null, "thread": null});
        for (k, x) in over.as_object().unwrap() {
            v[k] = x.clone();
        }
        v
    };
    assert_eq!(
        doing(all("elsewhere")),
        line(
            "elsewhere",
            json!({"words": "Sorting your photos", "done": 214, "of": 380, "since": 7, "step": "looking", "where": "t3", "thread": "Photos"})
        )
    );
    assert_eq!(
        doing(all("own")),
        line(
            "own",
            json!({"words": "Sorting your photos", "done": 214, "of": 380, "since": 7, "step": "looking"})
        ),
        "no place and no thread for something of her own"
    );
    for quiet in ["here", "night"] {
        assert_eq!(doing(all(quiet)), line(quiet, json!({})));
    }
    // Her Diary is no step, and neither is a word from a newer door. The rest still counts; so it does when a field can't be read.
    for step in ["diary", "moonwalking"] {
        let said = json!({"kind": "elsewhere", "since": 7, "step": step, "where": "the moon", "done": "many", "words": "  "});
        assert_eq!(
            doing(said),
            line("elsewhere", json!({"since": 7})),
            "{step}"
        );
    }
    // The same for something of her own: a step she allows, never her Diary.
    assert_eq!(
        doing(json!({"kind": "own", "step": "drawing"})),
        line("own", json!({"step": "drawing"}))
    );
    assert_eq!(
        doing(json!({"kind": "own", "step": "diary", "words": "Drawing"})),
        line("own", json!({"words": "Drawing"}))
    );
    for none in [json!(null), json!({"kind": "own_time"}), json!("own")] {
        assert_eq!(doing(none.clone()), Value::Null, "{none}");
    }
}

#[test]
fn a_picture_is_what_its_first_bytes_say() {
    let of = |b: &[u8]| Picture::of(b).map(Picture::word);
    assert_eq!(of(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
    assert_eq!(of(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
    assert_eq!(of(b"GIF89a"), Some("image/gif"));
    assert_eq!(of(b"RIFF\x01\x02\x03\x04WEBPVP8 "), Some("image/webp"));
    for none in [
        b"".as_slice(),
        b"<svg onload=x>",
        b"RIFF\x01\x02\x03\x04WAVE",
        b"<html>GIF89a",
        b"\0\0\0\x18ftypheic",
        b"%PDF-1.7",
    ] {
        assert_eq!(of(none), None);
    }
}

#[test]
fn turned_down_strips_body_cookie_and_file_header() {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/api/novie-tab/file")
        .header(header::CONTENT_LENGTH, "5")
        .header(header::TRANSFER_ENCODING, "chunked")
        .header(
            FILE_HEADER,
            "name=secret-tax.pdf&size=5&sha256=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        .header(header::COOKIE, format!("{COOKIE}=abc.def; other=1"))
        .body(Body::from("hello"))
        .unwrap();
    turned_down(&mut req);
    assert!(req.headers().get(FILE_HEADER).is_none());
    assert!(req.headers().get(header::CONTENT_LENGTH).is_none());
    assert!(req.headers().get(header::TRANSFER_ENCODING).is_none());
    let cookies: Vec<&str> = req
        .headers()
        .get_all(header::COOKIE)
        .iter()
        .map(|v| v.to_str().unwrap())
        .collect();
    assert_eq!(cookies, vec!["other=1"]);
}

#[tokio::test]
async fn empty_trailer_and_drip_frames_hit_file_deadlines() {
    use axum::http::HeaderMap;
    use futures_util::stream;
    use http_body::Frame;

    // 1. Repeated empty DATA frames never reset `between`.
    let mut empty_body = Body::from_stream(stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(15)).await;
        Some((Ok::<_, std::io::Error>(Bytes::new()), ()))
    }));
    let started = Instant::now();
    let why = next_data(
        &mut empty_body,
        Duration::from_millis(80),
        Instant::now() + Duration::from_millis(500),
    )
    .await
    .unwrap_err();
    assert_eq!(why.word(), "unfinished");
    assert!(started.elapsed() < Duration::from_millis(300));

    // 2. Repeated non-DATA trailer frames never reset `between`.
    let trailer_stream = stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(15)).await;
        Some((
            Ok::<_, std::io::Error>(Frame::trailers(HeaderMap::new())),
            (),
        ))
    });
    let mut trailer_body = Body::new(http_body_util::StreamBody::new(trailer_stream));
    let started = Instant::now();
    let why = next_data(
        &mut trailer_body,
        Duration::from_millis(80),
        Instant::now() + Duration::from_millis(500),
    )
    .await
    .unwrap_err();
    assert_eq!(why.word(), "unfinished");
    assert!(started.elapsed() < Duration::from_millis(300));

    // 3. 1-byte DATA frames faster than `between` still hit the overall `deadline`.
    let mut drip_body = Body::from_stream(stream::unfold((), |()| async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        Some((Ok::<_, std::io::Error>(Bytes::from_static(b"x")), ()))
    }));
    let deadline = Instant::now() + Duration::from_millis(120);
    let started = Instant::now();
    let mut got = 0usize;
    let err = loop {
        match next_data(&mut drip_body, Duration::from_millis(80), deadline).await {
            Ok(b) => got += b.len(),
            Err(e) => break e,
        }
    };
    assert_eq!(err.word(), "unfinished");
    assert!(got >= 1);
    assert!(started.elapsed() < Duration::from_millis(350));

    // 4. Stalled/lost transfers skip the second drain.
    assert!(!should_drain(&Err(Refusal::code(Code::Unfinished))));
    assert!(!should_drain(&Err(Refusal::Lost)));
    assert!(should_drain(&Err(Refusal::code(Code::TooLarge))));
}

#[test]
fn a_file_is_named_once_and_whole() {
    let sha = "a".repeat(64);
    let said = |name: &str, size: &str, sha: &str| format!("name={name}&size={size}&sha256={sha}");
    let good = Named::of(&said("a%20b.pdf", "7", &sha)).unwrap();
    assert_eq!((good.name.as_str(), good.size), ("a b.pdf", 7));
    let long = "a".repeat(256);
    for bad in [
        String::new(),
        said("", "7", &sha),
        said("   ", "7", &sha),
        said(".", "7", &sha),
        said("..", "7", &sha),
        said("a..b.pdf", "7", &sha),
        said("..%2F..%2Fetc%2Fpasswd", "7", &sha),
        said("a%2Fb.pdf", "7", &sha),
        said("a%5Cb.pdf", "7", &sha),
        said("a%E2%80%AEfdp.exe", "7", &sha),
        said("a%E2%81%A6b%E2%81%A9", "7", &sha),
        said("a%E2%80%8Bb", "7", &sha),
        said("a%E2%80%A8b", "7", &sha),
        said("a%E2%80%A9b", "7", &sha),
        said(&long, "7", &sha),
        said("a%00", "7", &sha),
        said("a%0A", "7", &sha),
        said("a", "0", &sha),
        said("a", "-1", &sha),
        said("a", "x", &sha),
        said("a", "7", "abc"),
        said("a", "7", &"A".repeat(64)),
        format!("{}&name=b", said("a", "7", &sha)),
        format!("{}&other=1", said("a", "7", &sha)),
    ] {
        assert!(Named::of(&bad).is_none(), "{bad}");
    }
}
