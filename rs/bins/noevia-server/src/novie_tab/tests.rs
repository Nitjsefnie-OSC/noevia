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
    let dir = tempfile::tempdir().unwrap();
    assert!(!read(&good(dir.path())).unwrap().unwrap().hears());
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
        assert_eq!(events[0].for_page().unwrap()["run"], line["run"]);
        words.push(code.word());
    }
    assert_eq!(words.len(), 11);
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
    assert_eq!(rows.len(), 2);
    for (row, (name, pressed)) in rows
        .iter()
        .zip([("unlock", Purpose::Unlock), ("once", Purpose::Once)])
    {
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
