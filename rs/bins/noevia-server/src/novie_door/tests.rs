//! What the operator set, checked at the start. The door itself: tests/hermes_diary/novie_door.rs.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt as _;

const HER_KEY: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAA6EHv/POEL4dcN0Y50vAmWfk1jCbpQ1fHdyGZBJVMbg=\n-----END PUBLIC KEY-----\n";

fn pem(kind: &str, der: &[u8]) -> String {
    format!(
        "-----BEGIN {kind}-----\n{}\n-----END {kind}-----\n",
        STANDARD.encode(der)
    )
}

struct Set {
    dir: tempfile::TempDir,
    env: HashMap<&'static str, String>,
}

impl Set {
    fn new() -> Set {
        let mut set = Set {
            dir: tempfile::tempdir().unwrap(),
            env: HashMap::from([
                (ENABLE_ENV, "1".to_owned()),
                (
                    ACCOUNT_ENV,
                    "00000000-0000-4000-8000-0000000000a1".to_owned(),
                ),
                (BIND_ENV, "127.0.0.1:8098".to_owned()),
                (CLIENT_ENV, "127.0.0.1".to_owned()),
            ]),
        };
        let cert = pem(
            "CERTIFICATE",
            include_bytes!("../../tests/fixtures/synthetic-tls/leaf.der"),
        );
        let key = pem(
            "PRIVATE KEY",
            include_bytes!("../../tests/fixtures/synthetic-tls/leaf.key.der"),
        );
        set.file(CERT_FILE_ENV, &cert, 0o444);
        set.file(KEY_FILE_ENV, &key, 0o400);
        set.file(HER_KEY_FILE_ENV, HER_KEY, 0o444);
        set
    }

    fn file(&mut self, name: &'static str, text: &str, mode: u32) {
        let path = self.dir.path().join(name);
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        self.env.insert(name, path.display().to_string());
    }

    fn read(&self) -> Result<Option<Settings>, String> {
        Settings::read(|k| self.env.get(k).cloned())
    }

    fn with(mut self, name: &'static str, value: &str) -> Set {
        self.env.insert(name, value.to_owned());
        self
    }
}

#[test]
fn off_is_off_whatever_else_is_set() {
    for off in ["", "0", " "] {
        let set = Set::new().with(ENABLE_ENV, off).with(BIND_ENV, "nonsense");
        assert!(set.read().unwrap().is_none(), "{off:?}");
    }
    assert!(Settings::read(|_| None).unwrap().is_none());
    assert_eq!(Set::new().read().unwrap().unwrap().account().len(), 36);
}

#[test]
fn a_wrong_setting_is_refused_by_name_and_shows_no_value() {
    // 203.0.113.0/24 and 198.51.100.0/24 are for examples.
    for (name, bad) in [
        (ENABLE_ENV, "yes"),
        (ACCOUNT_ENV, ""),
        (ACCOUNT_ENV, "somebody"),
        (ACCOUNT_ENV, "../../../../../../../../../../../../"),
        (BIND_ENV, ""),
        (BIND_ENV, "0.0.0.0:8098"),
        (BIND_ENV, "203.0.113.7:8098"),
        (BIND_ENV, "127.0.0.1:0"),
        (BIND_ENV, "127.0.0.1"),
        (BIND_ENV, "door.example:8098"),
        (BIND_ENV, "auto:"),
        (BIND_ENV, "auto:x"),
        (CLIENT_ENV, ""),
        (CLIENT_ENV, "198.51.100.4"),
        (CLIENT_ENV, "127.0.0.0/8"),
        (CLIENT_ENV, "0.0.0.0"),
        (CERT_FILE_ENV, ""),
        (CERT_FILE_ENV, "server.pem"),
        (CERT_FILE_ENV, "/nowhere/server.pem"),
        (KEY_FILE_ENV, "/nowhere/key.pem"),
        (HER_KEY_FILE_ENV, "/nowhere/her.pem"),
    ] {
        let why = Set::new().with(name, bad).read().unwrap_err();
        assert!(why.starts_with(name), "{bad:?}: {why}");
        assert!(bad.len() < 6 || !why.contains(bad), "{why}");
    }
}

#[test]
fn a_file_that_does_not_fit_is_refused() {
    let key = pem(
        "PRIVATE KEY",
        include_bytes!("../../tests/fixtures/synthetic-tls/leaf.key.der"),
    );
    let leaf = pem(
        "CERTIFICATE",
        include_bytes!("../../tests/fixtures/synthetic-tls/leaf.der"),
    );
    let other = pem(
        "CERTIFICATE",
        include_bytes!("../../tests/fixtures/synthetic-tls/ca.der"),
    );
    let two = format!("{leaf}{other}");
    for (name, text, mode, blamed) in [
        (KEY_FILE_ENV, key.as_str(), 0o440, KEY_FILE_ENV),
        (KEY_FILE_ENV, key.as_str(), 0o404, KEY_FILE_ENV),
        (KEY_FILE_ENV, "nonsense", 0o400, KEY_FILE_ENV),
        (CERT_FILE_ENV, leaf.as_str(), 0o666, CERT_FILE_ENV),
        (CERT_FILE_ENV, "nonsense", 0o444, CERT_FILE_ENV),
        (CERT_FILE_ENV, "", 0o444, CERT_FILE_ENV),
        (CERT_FILE_ENV, two.as_str(), 0o444, CERT_FILE_ENV),
        // Somebody else's certificate: the key isn't its key.
        (CERT_FILE_ENV, other.as_str(), 0o444, KEY_FILE_ENV),
        (HER_KEY_FILE_ENV, HER_KEY, 0o622, HER_KEY_FILE_ENV),
        (HER_KEY_FILE_ENV, key.as_str(), 0o444, HER_KEY_FILE_ENV),
    ] {
        let mut set = Set::new();
        set.file(name, text, mode);
        let why = set.read().unwrap_err();
        assert!(why.starts_with(blamed), "{name} {mode:o}: {why}");
        assert!(!why.contains("MC4") && !why.contains("nonsense"), "{why}");
    }
    // A link in the place of the file.
    let mut set = Set::new();
    let real = set.dir.path().join(CERT_FILE_ENV);
    let link = set.dir.path().join("link");
    std::os::unix::fs::symlink(real, &link).unwrap();
    set.env.insert(CERT_FILE_ENV, link.display().to_string());
    assert!(set.read().unwrap_err().starts_with(CERT_FILE_ENV));
}

#[test]
fn a_forwarded_request_is_known_by_its_headers() {
    for name in [
        "X-Forwarded-For",
        "x-forwarded-proto",
        "Forwarded",
        "X-Original-Forwarded-For",
        "Via",
        "X-Real-IP",
        "CF-Connecting-IP",
        "cf-ray",
        "True-Client-IP",
        "X-Client-IP",
    ] {
        let mut h = HeaderMap::new();
        h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            HeaderValue::from_static(""),
        );
        assert!(forwarded(&h), "{name}");
    }
    let mut h = HeaderMap::new();
    for name in ["host", "authorization", "accept-encoding", "x-novie-time"] {
        h.insert(name, HeaderValue::from_static("x"));
    }
    assert!(!forwarded(&h));
}

/// Goal, instructions, memory and a project's name are called his because only his own page's routes write them. Whoever
/// adds another writer (a tool, an import, Novie herself) has to come here and say who the author is then.
#[test]
fn only_his_own_routes_write_a_projects_goal_instructions_and_memory() {
    fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                sources(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let crates = root.join("../../crates");
    let mut files = Vec::new();
    for dir in [root.join("src"), crates.join("server-projects/src")] {
        sources(&dir, &mut files);
    }
    let mut writers = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        // The code before the file's own tests.
        let code = text.split("#[cfg(test)]\n#[allow").next().unwrap();
        let name = file.file_name().unwrap().to_str().unwrap().to_owned();
        for call in ["config::post(", "lifecycle::create("] {
            let times = code.matches(call).count();
            if times > 0 && name != "tests.rs" {
                writers.push(format!("{name} {call} {times}"));
            }
        }
    }
    writers.sort();
    assert_eq!(
        writers,
        [
            "project_config_routes.rs config::post( 1",
            // The page's own "new project", and an import of conversations (a name out of his file, no other words).
            "project_routes.rs lifecycle::create( 2",
        ],
        "a new writer of a project's own words: say in door_read.rs who its author is"
    );
}

/// "Off" says that the connections are gone only when they are. After two seconds it ends by force what is left.
#[tokio::test(start_paused = true)]
async fn off_waits_two_seconds_then_ends_what_is_left_by_force() {
    let live = Arc::new(Live::new(Some((true, None))));
    let now = tokio::time::Instant::now;
    let since = now();
    assert!(live.all_gone(live.end_all()).await, "there is none");
    assert_eq!(since.elapsed(), Duration::ZERO);

    // One that ends when told, and one that comes afterwards, which isn't meant.
    let (mut cut, slow) = live.join().unwrap();
    let until = live.end_all();
    let (late, new) = live.join().unwrap();
    assert!(cut.has_changed().unwrap() && !late.has_changed().unwrap());
    cut.mark_unchanged();
    let since = now();
    let ending = async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        drop(slow);
    };
    let (gone, ()) = tokio::join!(live.all_gone(until), ending);
    assert!(gone);
    assert!((700..720).contains(&since.elapsed().as_millis()));

    // One that never listens: ended at two seconds, not before.
    let (_deaf, open) = live.join().unwrap();
    let number = open.number;
    let task = egress::spawn_in_context(async move {
        let _open = open;
        std::future::pending::<()>().await;
    });
    live.can_be_ended(number, task.abort_handle());
    drop(new);
    let since = now();
    assert!(live.all_gone(live.end_all()).await);
    assert!((2000..2050).contains(&since.elapsed().as_millis()));
    assert!(task.await.unwrap_err().is_cancelled());

    // Only what even force doesn't end is "closing".
    let (_deaf, held) = live.join().unwrap();
    assert!(!live.all_gone(live.end_all()).await);
    drop(held);
    assert!(live.open.lock().unwrap().there.is_empty());
}

/// Two tabs at once: whatever the order in which the disk gets to it, his last press decides, in memory and in the file.
#[test]
fn the_last_press_wins_and_an_off_never_waits() {
    let d = tempfile::tempdir().unwrap();
    let file = || door_files::switch(d.path()).unwrap().0;
    let live = Live::new(Some((false, None)));

    // "On" begins, "off" comes before it is stored: the "on" is overtaken, whoever writes first.
    let (on, off) = (live.press(true), live.press(false));
    assert!(live.store(d.path(), on, true, 1));
    assert!(!live.on() && !file());
    assert!(live.store(d.path(), off, false, 2));
    assert!(!live.on() && !file());
    let (on, off) = (live.press(true), live.press(false));
    assert!(live.store(d.path(), off, false, 3) && live.store(d.path(), on, true, 4));
    assert!(!live.on() && !file());

    // "Off" while an "on" is being written: it holds at once, and it isn't undone when the writing is through.
    let on = live.press(true);
    let writing = live.storing.lock().unwrap();
    std::thread::scope(|s| {
        let store = s.spawn(|| live.store(d.path(), on, true, 5));
        let off = live.press(false);
        assert!(!live.on());
        drop(writing);
        assert!(store.join().unwrap());
        assert!(!live.on());
        assert!(live.store(d.path(), off, false, 6));
    });
    assert!(!live.on() && !file());

    // The other way round the "on" is the last word.
    let (off, on) = (live.press(false), live.press(true));
    assert!(!live.on(), "not before it is stored");
    assert!(live.store(d.path(), on, true, 7) && live.store(d.path(), off, false, 8));
    assert!(live.on() && file());
    assert_eq!(live.switch().stored, Some(true));
}

/// The press that came after the file was written but before memory knew: the one case the test above can't time.
#[test]
fn an_off_during_the_writing_of_an_on_has_the_last_word() {
    let d = tempfile::tempdir().unwrap();
    let live = Arc::new(Live::new(Some((false, None))));
    for round in 0..200 {
        let on = live.press(true);
        let writer = Arc::clone(&live);
        let dir = d.path().to_owned();
        let store = std::thread::spawn(move || writer.store(&dir, on, true, round));
        if round % 3 == 0 {
            std::thread::sleep(Duration::from_micros(u64::try_from(round).unwrap() * 5));
        }
        let off = live.press(false);
        store.join().unwrap();
        assert!(!live.on(), "round {round}");
        assert!(live.store(d.path(), off, false, round));
        assert!(!door_files::switch(d.path()).unwrap().0, "round {round}");
    }
}

/// A file that can't be read is not "off": she stays out, nothing is called saved, and his "off" is written.
#[test]
fn a_switch_nobody_can_read_is_written_and_not_called_saved() {
    let mut set = Set::new();
    let home = set
        .dir
        .path()
        .join("users/00000000-0000-4000-8000-0000000000a1");
    std::fs::create_dir_all(&home).unwrap();
    set.env
        .insert("UI_DATA_DIR", set.dir.path().display().to_string());
    let read = |set: &Set| set.read().unwrap().unwrap().live;
    door_files::set_switch(&home, true, 5).unwrap();
    assert!(read(&set).on());
    std::fs::write(home.join("novie-door.json"), "{").unwrap();
    let live = read(&set);
    assert!(!live.on());
    assert_eq!(live.switch().stored, None);
    let off = live.press(false);
    assert!(live.store(&home, off, false, 9));
    assert_eq!(door_files::switch(&home).unwrap(), (false, Some(9)));
    assert_eq!(live.switch().stored, Some(false));
}

#[test]
fn the_line_about_an_end_by_force_is_a_count_and_nothing_else() {
    assert_eq!(forced(3), "[novie-door] off: 3 ended by force");
}

/// The limit of knocks (its end-to-end half: `three_hundred_knocks_a_minute_and_no_more_also_while_it_is_off`). The count is
/// the door's own, for the one address that is let in: her machine, not a key, a connection or him.
#[test]
fn a_minute_holds_three_hundred_knocks_in_any_order() {
    let knock =
        |slot: &Mutex<VecDeque<Instant>>, at| room_at(slot, KNOCKS_A_MINUTE, true, at).is_ok();
    let begin = Instant::now();
    let at = |ms: u64| begin + Duration::from_millis(ms);

    // Ten a second for half a minute: 300 fit, and the next one doesn't, however often it tries.
    let slot = Mutex::default();
    for i in 0..300 {
        assert!(knock(&slot, at(i * 100)), "{i}");
    }
    for ms in (30_000..60_000).step_by(500) {
        assert!(!knock(&slot, at(ms)), "{ms}");
    }
    // The window slides: a minute after the first knock one place is free, not three hundred.
    assert!(knock(&slot, at(60_000)));
    assert!(!knock(&slot, at(60_050)));
    assert!(knock(&slot, at(60_100)));
    // In no minute there are ever more than 300.
    let mut came = Vec::new();
    let slot = Mutex::default();
    for ms in (0..200_000).step_by(37) {
        if knock(&slot, at(ms)) {
            came.push(ms);
        }
    }
    for (i, first) in came.iter().enumerate() {
        let within = came[i..]
            .iter()
            .take_while(|ms| **ms < first + 60_000)
            .count();
        assert!(within <= 300, "{within} from {first}");
    }
    assert!(came.len() > 900);
}

#[test]
fn a_burst_from_everywhere_at_once_gets_three_hundred_and_no_more() {
    let slot = Mutex::default();
    let through = std::sync::atomic::AtomicUsize::new(0);
    let together = std::sync::Barrier::new(16);
    std::thread::scope(|s| {
        for _ in 0..16 {
            s.spawn(|| {
                together.wait();
                for _ in 0..200 {
                    if room(&slot, KNOCKS_A_MINUTE, true).is_ok() {
                        through.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        }
    });
    assert_eq!(through.into_inner(), 300);
}

#[test]
fn a_count_nobody_can_read_lets_nobody_in() {
    let slot: Mutex<VecDeque<Instant>> = Mutex::default();
    let broken = std::thread::scope(|s| {
        s.spawn(|| {
            let _held = slot.lock().unwrap();
            std::panic::resume_unwind(Box::new("with the lock in its hand"));
        })
        .join()
    });
    assert!(broken.is_err() && slot.is_poisoned());
    for take in [true, false] {
        assert!(room(&slot, KNOCKS_A_MINUTE, take).is_err());
    }
}
