#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
#![cfg(target_os = "linux")]
use super::*;
use crate::section_writes::{Outcome, SectionWrites};
use serde_json::Value as V;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};
fn fixture() -> V {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/safe-defaults-python.v1.json"
    ))
    .unwrap()
}
fn order_fixture() -> V {
    serde_json::from_str(include_str!(
        "../../../tests/fixtures/safe-defaults-projector-order-python.v1.json"
    ))
    .unwrap()
}
fn raw_folder_names(models: &Path) -> Vec<String> {
    std::fs::read_dir(models.join("syn-folder"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}
fn ordered_case<'a>(original: &'a V, orders: &'a V, names: &[String]) -> &'a V {
    assert_eq!(names.len(), 4);
    for known in [
        "a-mmproj.gguf",
        "z-mmproj.gguf",
        "syn-folder-Q4.gguf",
        "z-syn-folder-draft-Q8.gguf",
    ] {
        assert_eq!(
            names.iter().filter(|name| name.as_str() == known).count(),
            1,
            "unexpected synthetic directory input"
        );
    }
    let a = names
        .iter()
        .position(|name| name == "a-mmproj.gguf")
        .unwrap();
    let z = names
        .iter()
        .position(|name| name == "z-mmproj.gguf")
        .unwrap();
    let variant = if a < z { "a-first" } else { "z-first" };
    let case = &orders["variants"][variant];
    for key in [
        "id", "steps", "files", "ini", "roles", "cap", "hard", "impl",
    ] {
        assert_eq!(case[key], original[key], "ordered fixture input {key}");
    }
    case
}
fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}
fn build(models: &Path, case: &V) {
    std::fs::create_dir(models).unwrap();
    if let Some(ini) = case["ini"].as_str() {
        std::fs::write(models.join("models.ini"), ini).unwrap();
    }
    for spec in case["files"].as_array().unwrap() {
        let path = models.join(spec[0].as_str().unwrap());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let data = if spec[1].is_object() {
            hex(spec[1]["gguf"].as_str().unwrap())
        } else {
            spec[1].as_str().unwrap().as_bytes().to_vec()
        };
        std::fs::write(&path, data).unwrap();
        let file = std::fs::File::options().write(true).open(path).unwrap();
        if let Some(size) = spec[1]["size"].as_u64() {
            file.set_len(size).unwrap();
        }
        file.set_modified(UNIX_EPOCH + Duration::from_secs(spec[2].as_u64().unwrap()))
            .unwrap();
    }
}
fn shown(plan: &Plan) -> V {
    match plan {
        Plan::Refused(status, detail) => serde_json::json!({"status":status,"detail":detail}),
        Plan::RefusedCoded(status, detail, code) => {
            serde_json::json!({"status":status,"detail":detail,"code":code})
        }
        Plan::Values(values, mtp) => {
            let mut map = serde_json::Map::new();
            for (k, v) in values.0.iter() {
                map.insert(k.to_owned(), V::String(v.to_owned()));
            }
            serde_json::json!({"status":200,"values":map,"mtp":mtp})
        }
    }
}
fn listing(root: &Path, prefix: &str, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(root).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if entry.file_type().unwrap().is_dir() {
            listing(&entry.path(), &rel, out)
        } else {
            out.push(rel)
        }
    }
}
/// Project intentional policy divergences onto the historical Python oracle fixture without
/// mutating the fixture bytes:
/// - noevia#4021: `ngl = 999` -> `ngl = auto`
/// - noevia#4265: `cache-type-k/v = q8_0` -> `f16` (owner rule: KV stays f16 on auto-created configs)
fn project_4021_json(mut value: V) -> V {
    for key in ["values", "section"] {
        if let Some(obj) = value.get_mut(key).and_then(V::as_object_mut) {
            if obj.get("ngl").and_then(V::as_str) == Some("999") {
                obj.insert("ngl".to_owned(), V::String("auto".to_owned()));
            }
            for kv in ["cache-type-k", "cache-type-v"] {
                if obj.get(kv).is_none() || obj.get(kv).and_then(V::as_str) == Some("q8_0") {
                    obj.insert(kv.to_owned(), V::String("f16".to_owned()));
                }
            }
        }
    }
    value
}

fn project_4021_ini(ini: &str, added_sections: &[String]) -> String {
    let mut out = String::with_capacity(ini.len());
    let mut in_added = false;
    let mut saw_k = false;
    let mut saw_v = false;
    let mut lines: Vec<&str> = ini.split_inclusive('\n').collect();
    let flush_kv = |out: &mut String, saw_k: &mut bool, saw_v: &mut bool| {
        if !*saw_k {
            out.push_str("cache-type-k = f16\n");
        }
        if !*saw_v {
            out.push_str("cache-type-v = f16\n");
        }
        *saw_k = false;
        *saw_v = false;
    };
    for chunk in lines.drain(..) {
        let trimmed = chunk.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_added {
                flush_kv(&mut out, &mut saw_k, &mut saw_v);
            }
            let name = &trimmed[1..trimmed.len() - 1];
            in_added = added_sections.iter().any(|s| s == name);
            saw_k = false;
            saw_v = false;
        }
        let ending = if chunk.ends_with('\n') { "\n" } else { "" };
        if in_added && trimmed == "ngl = 999" {
            out.push_str("ngl = auto");
            out.push_str(ending);
        } else if in_added && trimmed == "cache-type-k = q8_0" {
            saw_k = true;
            out.push_str("cache-type-k = f16");
            out.push_str(ending);
        } else if in_added && trimmed == "cache-type-v = q8_0" {
            saw_v = true;
            out.push_str("cache-type-v = f16");
            out.push_str(ending);
        } else {
            if in_added && trimmed.starts_with("cache-ram =") {
                flush_kv(&mut out, &mut saw_k, &mut saw_v);
                saw_k = true;
                saw_v = true;
            }
            if in_added && trimmed.starts_with("cache-type-k =") {
                saw_k = true;
            }
            if in_added && trimmed.starts_with("cache-type-v =") {
                saw_v = true;
            }
            out.push_str(chunk);
        }
    }
    if in_added {
        flush_kv(&mut out, &mut saw_k, &mut saw_v);
    }
    out
}

#[tokio::test]
async fn actual_python_plans_responses_and_final_files() {
    let fx = fixture();
    let orders = order_fixture();
    for key in ["oracle", "epoch", "stamp"] {
        assert_eq!(fx[key], orders[key], "ordered fixture provenance {key}");
    }
    let mut keys: Vec<_> = orders["variants"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    assert_eq!(keys, vec!["a-first", "z-first"]);
    for original in fx["cases"].as_array().unwrap() {
        let dir = tempfile::tempdir().unwrap();
        let models = dir.path().join("models");
        build(&models, original);
        // Directory enumeration is an input, observed before native output exists.
        let before =
            (original["id"] == "folder-head-projector-priority").then(|| raw_folder_names(&models));
        let case = match before.as_deref() {
            Some(names) => ordered_case(original, &orders, names),
            None => original,
        };
        let ini = models.join("models.ini");
        let epoch = fx["epoch"].as_u64().unwrap();
        let writes = SectionWrites::with_clock(
            &ini,
            (
                case["cap"].as_i64().unwrap(),
                case["hard"].as_i64().unwrap(),
            ),
            Arc::new(move || UNIX_EPOCH + Duration::from_secs(epoch)),
        );
        writes.set_safe_models(&models);
        let mut added_sections = Vec::new();
        for (step, want) in case["steps"]
            .as_array()
            .unwrap()
            .iter()
            .zip(case["answers"].as_array().unwrap())
        {
            let raw = step["path"].as_str().unwrap().split('/').nth(4).unwrap();
            let name = crate::lossy_unquote(raw);
            let guard = writes.lock().await;
            let native = plan(&models, &ini, &name).unwrap();
            assert_eq!(
                shown(&native),
                project_4021_json(
                    serde_json::from_str::<V>(want["plan"]["body"].as_str().unwrap()).unwrap()
                ),
                "{} plan {name}",
                case["id"]
            );
            let got = crate::section_writes::safe_defaults_name(&name)
                .err()
                .unwrap_or_else(|| writes.native_defaults(&name));
            match got {
                Outcome::Json(status, body) => {
                    assert_eq!(
                        u64::from(status),
                        want["status"].as_u64().unwrap(),
                        "{}",
                        case["id"]
                    );
                    let mut got_json = serde_json::from_slice::<V>(&body).unwrap();
                    let mut want_json = project_4021_json(
                        serde_json::from_str::<V>(want["body"].as_str().unwrap()).unwrap(),
                    );
                    if status == 200 {
                        added_sections.push(name.clone());
                    }
                    if got_json.get("section").is_some() {
                        let actual_rev =
                            format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
                        assert_eq!(
                            got_json["revision"].as_str(),
                            Some(actual_rev.as_str()),
                            "{} revision matches written ini",
                            case["id"]
                        );
                        got_json.as_object_mut().unwrap().remove("revision");
                        want_json.as_object_mut().unwrap().remove("revision");
                    }
                    assert_eq!(got_json, want_json, "{}", case["id"]);
                }
                Outcome::Failed => panic!("{} failed", case["id"]),
            }
            drop(guard);
            if let Some(names) = &before {
                assert_eq!(
                    &raw_folder_names(&models),
                    names,
                    "companion order changed during native replay"
                );
            }
        }
        assert_eq!(
            std::fs::read_to_string(&ini).ok().as_deref(),
            case["final"]["ini"]
                .as_str()
                .map(|ini| project_4021_ini(ini, &added_sections))
                .as_deref(),
            "{}",
            case["id"]
        );
        if let Some(names) = &before {
            assert_eq!(
                &raw_folder_names(&models),
                names,
                "companion order changed after native replay"
            );
        }
        let mut names = Vec::new();
        listing(&models, "", &mut names);
        names.sort();
        assert_eq!(
            serde_json::json!(names),
            case["final"]["listing"],
            "{}",
            case["id"]
        );
    }
}
#[tokio::test]
async fn a_link_leaving_the_models_root_never_creates_a_section() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let outside = dir.path().join("outside.gguf");
    std::fs::write(&outside, b"synthetic outside sentinel").unwrap();
    symlink(&outside, models.join("syn.gguf")).unwrap();
    let ini = models.join("models.ini");
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, body) = writes.native_defaults("syn") else {
        panic!("no refusal")
    };
    assert_eq!(status, 503);
    assert_eq!(
        body,
        b"{\"detail\":\"Native safe defaults are unavailable\"}"
    );
    assert!(!ini.exists());
    assert_eq!(
        std::fs::read(outside).unwrap(),
        b"synthetic outside sentinel"
    );
    drop(guard);
}

#[tokio::test]
async fn safe_defaults_uses_ngl_auto_instead_of_999() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    std::fs::write(
        models.join("syn-fit.gguf"),
        b"GGUF\x03\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00",
    )
    .unwrap();
    let ini = models.join("models.ini");
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, body) = writes.native_defaults("syn-fit") else {
        panic!("expected json response");
    };
    drop(guard);
    assert_eq!(status, 200);
    let parsed: V = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["section"]["ngl"], "auto");
    let text = std::fs::read_to_string(&ini).unwrap();
    assert!(text.contains("\nngl = auto\n"), "{text}");
    assert!(!text.contains("ngl = 999"), "{text}");
}

#[tokio::test]
async fn safe_defaults_refuses_duplicate_file_even_when_library_section_precedes_it() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let subdir = models
        .join("uncensored")
        .join("Inkling-2-Mini-abliterated-IQ4_NL");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::write(
        subdir.join("Huihui-Inkling-2-Mini-abliterated-IQ4_NL.gguf"),
        b"synthetic inkling weights",
    )
    .unwrap();
    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        concat!(
            "[Flash-Library]\n",
            "model = /library/candidates/flash.gguf\n\n",
            "[Inkling-2-Mini-abliterated-IQ4_NL]\n",
            "model = /models/uncensored/Inkling-2-Mini-abliterated-IQ4_NL/Huihui-Inkling-2-Mini-abliterated-IQ4_NL.gguf\n",
            "tensor-split = 13,87\n",
        ),
    )
    .unwrap();
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, body) =
        writes.native_defaults("Huihui-Inkling-2-Mini-abliterated-IQ4_NL")
    else {
        panic!("expected json refusal");
    };
    drop(guard);
    assert_eq!(status, 409);
    let parsed: V = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        parsed["detail"],
        "another settings section already uses this file"
    );
}

#[tokio::test]
async fn safe_defaults_refuses_duplicate_file_with_noncanonical_models_path() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let subdir = models.join("uncensored").join("inkling");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::write(subdir.join("syn-dup.gguf"), b"synthetic weights").unwrap();
    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[tuned-syn]\nmodel = /models//uncensored/./inkling/syn-dup.gguf\n",
    )
    .unwrap();
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, body) = writes.native_defaults("syn-dup") else {
        panic!("expected json refusal");
    };
    drop(guard);
    assert_eq!(status, 409);
    let parsed: V = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        parsed["detail"],
        "another settings section already uses this file"
    );
}

#[tokio::test]
async fn safe_defaults_still_refuses_503_when_existing_models_entry_symlinks_outside() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let outside = dir.path().join("outside.gguf");
    std::fs::write(&outside, b"synthetic outside sentinel").unwrap();
    symlink(&outside, models.join("escape.gguf")).unwrap();
    std::fs::write(models.join("local.gguf"), b"synthetic local weights").unwrap();
    let ini = models.join("models.ini");
    std::fs::write(&ini, "[escaped]\nmodel = /models/escape.gguf\n").unwrap();
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, _) = writes.native_defaults("local") else {
        panic!("expected json refusal");
    };
    drop(guard);
    assert_eq!(status, 503);
}

#[tokio::test]
async fn safe_defaults_refuses_traversal_and_nul_and_normalizes_leading_slashes_and_dots() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let subdir = models.join("uncensored").join("inkling");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::write(subdir.join("syn-dup.gguf"), b"synthetic weights").unwrap();
    let ini = models.join("models.ini");

    // Leading double slash and `/./models/...` must normalize into `/models/` and refuse 409.
    for path in [
        "//models/uncensored/inkling/syn-dup.gguf",
        "/./models/./uncensored//inkling/syn-dup.gguf",
    ] {
        std::fs::write(&ini, format!("[tuned-syn]\nmodel = {path}\n")).unwrap();
        let writes = SectionWrites::new(&ini, (1024, 2048));
        writes.set_safe_models(&models);
        let guard = writes.lock().await;
        let Outcome::Json(status, body) = writes.native_defaults("syn-dup") else {
            panic!("expected json refusal for {path}");
        };
        drop(guard);
        assert_eq!(status, 409, "expected 409 duplicate refusal for {path}");
        let parsed: V = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            parsed["detail"],
            "another settings section already uses this file"
        );
    }

    // Traversal (`..`) and NUL under an external-looking prefix must fail closed (503), never skip.
    for bad_path in [
        "/library/../models/uncensored/inkling/syn-dup.gguf",
        "/library/candidates/bad\0name.gguf",
    ] {
        let original = format!("[ext-bad]\nmodel = {bad_path}\n");
        std::fs::write(&ini, &original).unwrap();
        let writes = SectionWrites::new(&ini, (1024, 2048));
        writes.set_safe_models(&models);
        let guard = writes.lock().await;
        let Outcome::Json(status, _) = writes.native_defaults("syn-dup") else {
            panic!("expected json refusal for {bad_path:?}");
        };
        drop(guard);
        assert_eq!(status, 503, "expected fail-closed 503 for {bad_path:?}");
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), original);
    }
}

#[tokio::test]
async fn safe_defaults_refuses_short_m_key_and_in_root_symlink_and_hardlink_duplicates() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let subdir = models.join("uncensored").join("inkling");
    std::fs::create_dir_all(&subdir).unwrap();
    let real_file = subdir.join("syn-dup.gguf");
    std::fs::write(&real_file, b"synthetic weights").unwrap();
    symlink(
        "uncensored/inkling/syn-dup.gguf",
        models.join("inroot-symlink.gguf"),
    )
    .unwrap();
    std::fs::hard_link(&real_file, models.join("inroot-hardlink.gguf")).unwrap();
    let ini = models.join("models.ini");

    for (label, ini_text) in [
        (
            "short m key",
            "[tuned-m]\nm = /models/uncensored/inkling/syn-dup.gguf\n",
        ),
        (
            "in-root symlink",
            "[tuned-sym]\nmodel = /models/inroot-symlink.gguf\n",
        ),
        (
            "in-root hardlink",
            "[tuned-hard]\nmodel = /models/inroot-hardlink.gguf\n",
        ),
    ] {
        std::fs::write(&ini, ini_text).unwrap();
        let writes = SectionWrites::new(&ini, (1024, 2048));
        writes.set_safe_models(&models);
        let guard = writes.lock().await;
        let Outcome::Json(status, body) = writes.native_defaults("syn-dup") else {
            panic!("expected json refusal for {label}");
        };
        drop(guard);
        assert_eq!(status, 409, "expected 409 for {label}");
        let parsed: V = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            parsed["detail"],
            "another settings section already uses this file"
        );
        assert_eq!(std::fs::read_to_string(&ini).unwrap(), ini_text);
    }
}

#[tokio::test]
async fn safe_defaults_prod_shaped_ini_preserved_on_409_and_appends_only_on_200() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let subdir = models
        .join("uncensored")
        .join("Inkling-2-Mini-abliterated-IQ4_NL");
    std::fs::create_dir_all(&subdir).unwrap();
    std::fs::write(
        subdir.join("Huihui-Inkling-2-Mini-abliterated-IQ4_NL.gguf"),
        b"synthetic inkling weights",
    )
    .unwrap();
    let valid_gguf = hex(
        "4747554603000000000000000000000002000000000000001400000000000000\
         67656e6572616c2e617263686974656374757265080000000500000000000000\
         73796e7468140000000000000073796e74682e636f6e746578745f6c656e6774\
         680400000000100000",
    );
    std::fs::write(models.join("syn-new-model.gguf"), &valid_gguf).unwrap();

    let prod_ini = concat!(
        "version = 1\n",
        "# Managed prod preset header comment\n\n",
        "[*]\n",
        "threads = 16\n",
        "threads-batch = 16\n\n",
        "[Flash-Library]\n",
        "# Library candidate outside /models\n",
        "model = /library/candidates/flash.gguf\n",
        "ngl = 999\n\n",
        "[Inkling-2-Mini-abliterated-IQ4_NL]\n",
        "# Tuned split preset\n",
        "model = /models/uncensored/Inkling-2-Mini-abliterated-IQ4_NL/Huihui-Inkling-2-Mini-abliterated-IQ4_NL.gguf\n",
        "ngl = 999\n",
        "tensor-split = 13,87\n",
    );
    let ini = models.join("models.ini");
    std::fs::write(&ini, prod_ini).unwrap();

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status_dup, _) =
        writes.native_defaults("Huihui-Inkling-2-Mini-abliterated-IQ4_NL")
    else {
        panic!("expected json 409");
    };
    assert_eq!(status_dup, 409);
    // Prod-shaped ini must be byte-identical after a 409 refusal.
    assert_eq!(std::fs::read(&ini).unwrap(), prod_ini.as_bytes());

    // Adding an unregistered model must preserve existing bytes verbatim and only append.
    let Outcome::Json(status_ok, body_ok) = writes.native_defaults("syn-new-model") else {
        panic!("expected json 200");
    };
    drop(guard);
    assert_eq!(status_ok, 200);
    let parsed: V = serde_json::from_slice(&body_ok).unwrap();
    assert_eq!(parsed["section"]["ngl"], "auto");
    let after = std::fs::read_to_string(&ini).unwrap();
    assert!(
        after.starts_with(prod_ini),
        "existing prod-shaped ini prefix was altered:\n{after}"
    );
    let appended = &after[prod_ini.len()..];
    assert!(appended.contains("[syn-new-model]\n"), "{appended}");
    assert!(appended.contains("\nngl = auto\n"), "{appended}");
    assert!(!appended.contains("ngl = 999"), "{appended}");
}

#[cfg(feature = "native-download-plan")]
#[tokio::test]
async fn safe_defaults_valid_gguf_header_overlay_overrides_ngl_auto_or_keeps_auto() {
    let valid_gguf = hex(
        "4747554603000000000000000000000002000000000000001400000000000000\
         67656e6572616c2e617263686974656374757265080000000500000000000000\
         73796e7468140000000000000073796e74682e636f6e746578745f6c656e6774\
         680400000000100000",
    );
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    std::fs::write(models.join("syn-fit-overlay.gguf"), &valid_gguf).unwrap();
    std::fs::write(models.join("syn-nofit-overlay.gguf"), &valid_gguf).unwrap();
    let ini = models.join("models.ini");

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);

    let asked_fit = crate::setup::Asked {
        setup: crate::setup::Setup {
            section: "syn-fit-overlay".to_owned(),
            repo: "lab/syn".to_owned(),
            file: "syn-fit-overlay.gguf".to_owned(),
            mode: "fit".to_owned(),
            created_at: 1,
            applied: None,
            card: None,
        },
        plan: Ok(serde_json::json!({
            "fits": true,
            "preset": {
                "n-gpu-layers": "42",
                "tensor-split": "50,50"
            }
        })),
    };
    let guard = writes.lock().await;
    let (Outcome::Json(status_fit, body_fit), laid_fit) =
        writes.native_defaults_asked("syn-fit-overlay", &asked_fit)
    else {
        panic!("expected json 200 for fitting overlay");
    };
    assert_eq!(status_fit, 200);
    assert!(laid_fit.iter().any(|k| k == "ngl"));
    let parsed_fit: V = serde_json::from_slice(&body_fit).unwrap();
    assert_eq!(parsed_fit["section"]["ngl"], "42");
    assert_eq!(parsed_fit["section"]["tensor-split"], "50,50");

    let asked_nofit = crate::setup::Asked {
        setup: crate::setup::Setup {
            section: "syn-nofit-overlay".to_owned(),
            repo: "lab/syn".to_owned(),
            file: "syn-nofit-overlay.gguf".to_owned(),
            mode: "fit".to_owned(),
            created_at: 2,
            applied: None,
            card: None,
        },
        plan: Ok(serde_json::json!({
            "fits": false,
            "problem": "Model exceeds available VRAM.",
            "preset": {
                "n-gpu-layers": "12"
            }
        })),
    };
    let (Outcome::Json(status_nofit, body_nofit), laid_nofit) =
        writes.native_defaults_asked("syn-nofit-overlay", &asked_nofit)
    else {
        panic!("expected json 200 for non-fitting overlay");
    };
    drop(guard);
    assert_eq!(status_nofit, 200);
    assert!(laid_nofit.is_empty());
    let parsed_nofit: V = serde_json::from_slice(&body_nofit).unwrap();
    assert_eq!(parsed_nofit["section"]["ngl"], "auto");

    let text = std::fs::read_to_string(&ini).unwrap();
    let fit_sec = text
        .split("[syn-fit-overlay]\n")
        .nth(1)
        .unwrap()
        .split("\n[")
        .next()
        .unwrap();
    let ngl_lines: Vec<&str> = fit_sec
        .lines()
        .filter(|l| l.starts_with("ngl ") || l.starts_with("n-gpu-layers"))
        .collect();
    assert_eq!(ngl_lines, vec!["ngl = 42"], "fit section:\n{fit_sec}");
    assert!(fit_sec.contains("tensor-split = 50,50"), "{fit_sec}");

    let nofit_sec = text.split("[syn-nofit-overlay]\n").nth(1).unwrap();
    assert!(nofit_sec.contains("ngl = auto"), "{nofit_sec}");
    assert!(!nofit_sec.contains("ngl = 12"), "{nofit_sec}");
}

#[tokio::test]
async fn safe_defaults_malformed_ini_refuses_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    std::fs::write(models.join("syn-fresh.gguf"), b"synthetic weights").unwrap();
    let ini = models.join("models.ini");
    let broken = "[unclosed-section\nmodel = /models/other.gguf\nnot_a_key_value_line\n";
    std::fs::write(&ini, broken).unwrap();

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let guard = writes.lock().await;
    let Outcome::Json(status, _) = writes.native_defaults("syn-fresh") else {
        panic!("expected json refusal on malformed ini");
    };
    drop(guard);
    assert_ne!(status, 200);
    assert_eq!(std::fs::read_to_string(&ini).unwrap(), broken);
}

/// Build a minimal valid GGUF v3 header containing the given string and u32 metadata entries.
fn synth_gguf(strings: &[(&str, &str)], u32s: &[(&str, u32)]) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.extend_from_slice(b"GGUF");
    buf.extend_from_slice(&3u32.to_le_bytes()); // version 3
    buf.extend_from_slice(&0u64.to_le_bytes()); // tensor_count
    buf.extend_from_slice(&((strings.len() + u32s.len()) as u64).to_le_bytes()); // kv_count
    for (k, v) in strings {
        buf.extend_from_slice(&(k.len() as u64).to_le_bytes());
        buf.extend_from_slice(k.as_bytes());
        buf.extend_from_slice(&8u32.to_le_bytes()); // GGUF_TYPE_STRING
        buf.extend_from_slice(&(v.len() as u64).to_le_bytes());
        buf.extend_from_slice(v.as_bytes());
    }
    for (k, v) in u32s {
        buf.extend_from_slice(&(k.len() as u64).to_le_bytes());
        buf.extend_from_slice(k.as_bytes());
        buf.extend_from_slice(&4u32.to_le_bytes()); // GGUF_TYPE_UINT32
        buf.extend_from_slice(&v.to_le_bytes());
    }
    buf
}

fn unregistered_list(models: &Path, ini: &Path) -> Vec<String> {
    let reader = Files::new(models, ini).unwrap();
    let bytes = reader.response(None, false).unwrap();
    let body: V = serde_json::from_slice(&bytes).unwrap();
    body["unregistered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_owned())
        .collect()
}

/// noevia#4265 Rule 1: a GGUF referenced by another section as model-draft, spec-draft-model, or
/// mmproj is never auto-sectioned and never appears in `unregistered`.
#[tokio::test]
async fn rule1_claimed_by_model_draft_spec_draft_or_mmproj_never_auto_sectioned() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    // Deliberately neutral filenames so ONLY Rule 1 (claim keys) blocks them.
    for f in ["main.gguf", "aux-a.gguf", "aux-b.gguf", "aux-c.gguf"] {
        std::fs::write(models.join(f), &llama).unwrap();
    }
    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[main]
model = /models/main.gguf
model-draft = /models/aux-a.gguf
spec-draft-model = /models/aux-b.gguf
mmproj = /models/aux-c.gguf
",
    )
    .unwrap();

    // All three auxiliary files must be absent from `unregistered` and refused with 409.
    assert!(unregistered_list(&models, &ini).is_empty());
    for aux in ["aux-a", "aux-b", "aux-c"] {
        let p = plan(&models, &ini, aux).unwrap();
        assert!(
            matches!(p, Plan::Refused(409, _)),
            "expected 409 for claimed aux {aux}, got {}",
            shown(&p)
        );
    }

    // Mutant check: once `model-draft` is removed from [main], `aux-a` becomes registerable.
    std::fs::write(
        &ini,
        "[main]
model = /models/main.gguf
spec-draft-model = /models/aux-b.gguf
mmproj = /models/aux-c.gguf
",
    )
    .unwrap();
    assert_eq!(unregistered_list(&models, &ini), vec!["aux-a"]);
    assert!(matches!(
        plan(&models, &ini, "aux-a").unwrap(),
        Plan::Values(_, _)
    ));
}

/// noevia#4265 Rule 2: a split part that is not 00001-of-N is never auto-sectioned, and a split
/// set missing part 1 is skipped and refused until part 1 is present.
#[tokio::test]
async fn rule2_non_part1_split_and_orphan_split_set_never_auto_sectioned() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let sub = models.join("Unbound");
    std::fs::create_dir_all(&sub).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    std::fs::write(sub.join("Qwen-Unbound-Q4_K_M-00002-of-00002.gguf"), &llama).unwrap();
    let ini = models.join("models.ini");
    std::fs::write(&ini, "").unwrap();

    // Part 1 is missing: omitted from `unregistered`, and both stem and explicit part-2 name refused.
    assert!(unregistered_list(&models, &ini).is_empty());
    assert!(matches!(
        plan(&models, &ini, "Qwen-Unbound-Q4_K_M").unwrap(),
        Plan::Refused(400, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "Qwen-Unbound-Q4_K_M-00002-of-00002").unwrap(),
        Plan::Refused(400, _)
    ));

    // Mutant check: once part 1 (00001-of-00002) arrives, stem IS registerable and points at part 1.
    std::fs::write(sub.join("Qwen-Unbound-Q4_K_M-00001-of-00002.gguf"), &llama).unwrap();
    assert_eq!(
        unregistered_list(&models, &ini),
        vec!["Qwen-Unbound-Q4_K_M"]
    );
    let Plan::Values(values, _) = plan(&models, &ini, "Qwen-Unbound-Q4_K_M").unwrap() else {
        panic!("expected 200 once part 1 exists");
    };
    assert_eq!(
        values.get("model"),
        Some("/models/Unbound/Qwen-Unbound-Q4_K_M-00001-of-00002.gguf")
    );
    // Explicit part-2 name is STILL refused even when part 1 exists.
    assert!(matches!(
        plan(&models, &ini, "Qwen-Unbound-Q4_K_M-00002-of-00002").unwrap(),
        Plan::Refused(400, _)
    ));
}

/// noevia#4265 Rule 3: draft-head and MTP-head files (by name pattern OR GGUF metadata) are
/// never auto-sectioned, regardless of size.
#[tokio::test]
async fn rule3_draft_and_mtp_heads_blocked_by_name_pattern_and_gguf_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let dflash_dir = models.join("DFlash");
    std::fs::create_dir_all(&dflash_dir).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );

    // Name patterns: DFlash tap0 / tap1 and mtp-head
    for name in [
        "Qwen4-35B-A3B-DFlash2-RadixArk-tap0-Q8_0.gguf",
        "Qwen4-35B-A3B-DFlash2-RadixArk-tap1-Q8_0.gguf",
        "Qwen4-35B-A3B-mtp-head-Q8_0.gguf",
    ] {
        std::fs::write(dflash_dir.join(name), &llama).unwrap();
    }

    // Neutral filenames with draft/dflash GGUF metadata vs normal llama GGUF metadata
    let dflash_meta = synth_gguf(&[("general.architecture", "dflash")], &[]);
    let draft_type = synth_gguf(
        &[("general.architecture", "llama"), ("general.type", "draft")],
        &[],
    );
    std::fs::write(models.join("neutral-arch-head.gguf"), &dflash_meta).unwrap();
    std::fs::write(models.join("neutral-type-head.gguf"), &draft_type).unwrap();
    std::fs::write(models.join("neutral-normal.gguf"), &llama).unwrap();

    let ini = models.join("models.ini");
    std::fs::write(&ini, "").unwrap();

    // Name-pattern draft/MTP heads are omitted from `unregistered` and refused with 400.
    let unreg = unregistered_list(&models, &ini);
    assert!(!unreg
        .iter()
        .any(|s| s.contains("DFlash2") || s.contains("mtp-head")));
    for name in [
        "Qwen4-35B-A3B-DFlash2-RadixArk-tap0-Q8_0",
        "Qwen4-35B-A3B-DFlash2-RadixArk-tap1-Q8_0",
        "Qwen4-35B-A3B-mtp-head-Q8_0",
    ] {
        assert!(
            matches!(plan(&models, &ini, name).unwrap(), Plan::Refused(400, _)),
            "expected 400 for draft/mtp name {name}"
        );
    }

    // Metadata-identified draft heads (neutral filenames) are refused with 400.
    assert!(matches!(
        plan(&models, &ini, "neutral-arch-head").unwrap(),
        Plan::Refused(400, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "neutral-type-head").unwrap(),
        Plan::Refused(400, _)
    ));

    // Mutant check: neutral filename with normal llama metadata succeeds.
    assert!(matches!(
        plan(&models, &ini, "neutral-normal").unwrap(),
        Plan::Values(_, _)
    ));
}

/// noevia#4265 Rule 4: sections held in `models.held.ini` or removed by an operator via
/// `SectionWrites::delete` are never re-added by auto-sectioning.
#[tokio::test]
async fn rule4_operator_removed_and_held_sections_are_not_re_added() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    for f in [
        "parked-model.gguf",
        "aliased-file.gguf",
        "ephemeral-model.gguf",
    ] {
        std::fs::write(models.join(f), &llama).unwrap();
    }
    let ini = models.join("models.ini");
    std::fs::write(&ini, "").unwrap();
    let held = models.join("models.held.ini");
    std::fs::write(
        &held,
        "[parked-model]
model = /models/parked-model.gguf

[aliased-held]
model = /models/aliased-file.gguf
",
    )
    .unwrap();

    // Both held section name and held file alias are omitted from `unregistered` and refused (409).
    assert_eq!(unregistered_list(&models, &ini), vec!["ephemeral-model"]);
    assert!(matches!(
        plan(&models, &ini, "parked-model").unwrap(),
        Plan::Refused(409, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "aliased-file").unwrap(),
        Plan::Refused(409, _)
    ));

    // Mutant check for models.held.ini: removing models.held.ini allows registration.
    std::fs::remove_file(&held).unwrap();
    assert!(matches!(
        plan(&models, &ini, "parked-model").unwrap(),
        Plan::Values(_, _)
    ));

    // Operator API delete: register ephemeral-model, then delete it -> safe-defaults refuses 409.
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let _guard = writes.lock().await;
    let Outcome::Json(st_add, body_add) = writes.native_defaults("ephemeral-model") else {
        panic!("expected json");
    };
    assert_eq!(st_add, 200);
    let rev = serde_json::from_slice::<V>(&body_add).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    let Outcome::Json(st_del, _) = writes.delete("ephemeral-model", &rev) else {
        panic!("expected json");
    };
    assert_eq!(st_del, 200);

    // Re-running auto-sectioning must refuse with 409 and NOT re-add [ephemeral-model].
    let Outcome::Json(st_readd, _) = writes.native_defaults("ephemeral-model") else {
        panic!("expected json");
    };
    assert_eq!(st_readd, 409);
    assert!(!std::fs::read_to_string(&ini)
        .unwrap()
        .contains("[ephemeral-model]"));
}

/// noevia#4265 Rule 5: auto-created sections keep KV cache at f16 (never q8_0).
#[tokio::test]
async fn rule5_auto_created_sections_keep_kv_f16_never_q8_0() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 32768)],
    );
    std::fs::write(models.join("kv-check.gguf"), &llama).unwrap();
    let ini = models.join("models.ini");
    std::fs::write(&ini, "").unwrap();

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let _guard = writes.lock().await;
    let Outcome::Json(status, body) = writes.native_defaults("kv-check") else {
        panic!("expected json");
    };
    assert_eq!(status, 200);
    let parsed: V = serde_json::from_slice(&body).unwrap();
    assert_eq!(parsed["section"]["cache-type-k"].as_str(), Some("f16"));
    assert_eq!(parsed["section"]["cache-type-v"].as_str(), Some("f16"));
    let ini_text = std::fs::read_to_string(&ini).unwrap();
    assert!(ini_text.contains("cache-type-k = f16"), "{ini_text}");
    assert!(ini_text.contains("cache-type-v = f16"), "{ini_text}");
    assert!(
        !ini_text.contains("q8_0"),
        "auto-created section must never write q8_0 KV:
{ini_text}"
    );
}

/// noevia#4265 R67 Item 1: large (> 2 GiB) models named Eagle2-9B / RWKV-Eagle-7B / Medusa-13B
/// with general.type=model are NEVER over-blocked by name alone, while DFlash2 + tap0 IS refused,
/// and a small model claimed only as a draft gets a clear 409 message naming the parent section.
#[tokio::test]
async fn r67_item1_large_eagle_medusa_offered_dflash_tap_refused_and_draft_claim_message() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let full_model = synth_gguf(
        &[("general.architecture", "llama"), ("general.type", "model")],
        &[("llama.context_length", 8192)],
    );
    let over_2gib: u64 = 2 * 1024 * 1024 * 1024 + 4096;
    for name in ["Eagle2-9B.gguf", "RWKV-Eagle-7B.gguf", "Medusa-13B.gguf"] {
        let p = models.join(name);
        std::fs::write(&p, &full_model).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(over_2gib)
            .unwrap();
    }
    // DFlash2 + tap0 head even > 2 GiB must be refused (rule (c)).
    let dflash_tap = models.join("Qwen4-35B-A3B-DFlash2-RadixArk-tap0-Q8_0.gguf");
    std::fs::write(&dflash_tap, &full_model).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&dflash_tap)
        .unwrap()
        .set_len(over_2gib)
        .unwrap();

    // Small helper model claimed ONLY via model-draft by [main]
    std::fs::write(models.join("main.gguf"), &full_model).unwrap();
    std::fs::write(models.join("small-helper.gguf"), &full_model).unwrap();

    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[main]\nmodel = /models/main.gguf\nmodel-draft = /models/small-helper.gguf\n",
    )
    .unwrap();

    let unreg = unregistered_list(&models, &ini);
    for stem in ["Eagle2-9B", "RWKV-Eagle-7B", "Medusa-13B"] {
        assert!(
            unreg.contains(&stem.to_owned()),
            "large model {stem} must be offered in unregistered, got {unreg:?}"
        );
        assert!(
            matches!(plan(&models, &ini, stem).unwrap(), Plan::Values(_, _)),
            "large model {stem} must be accepted by safe-defaults"
        );
    }
    assert!(
        !unreg.contains(&"Qwen4-35B-A3B-DFlash2-RadixArk-tap0-Q8_0".to_owned()),
        "DFlash2 tap0 must be omitted from unregistered"
    );
    assert!(matches!(
        plan(&models, &ini, "Qwen4-35B-A3B-DFlash2-RadixArk-tap0-Q8_0").unwrap(),
        Plan::Refused(400, _)
    ));

    // Draft-only claim must give clear 409 message naming [main]
    assert!(!unreg.contains(&"small-helper".to_owned()));
    let Plan::Refused(status, msg) = plan(&models, &ini, "small-helper").unwrap() else {
        panic!("expected 409 refusal for draft-claimed small-helper");
    };
    assert_eq!(status, 409);
    assert_eq!(msg, "used as a draft by [main]; add it manually");
}

/// noevia#4265 R67 Items 2 & 3: durable models.removed.json across restarts, PUT models-ini
/// (including repairing duplicates), alias tracking by path/(dev,ino), save_section clearing,
/// delete() recording before forget_role, and safe_defaults() honouring removals.
#[tokio::test]
async fn r67_items2_3_durable_removed_restart_put_alias_save_clear_and_forget_role_order() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    for f in [
        "real-stem.gguf",
        "put-removed.gguf",
        "dup-keep.gguf",
        "role-fail.gguf",
        "child-plan.gguf",
    ] {
        std::fs::write(models.join(f), &llama).unwrap();
    }
    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[my-alias]\nmodel = /models/real-stem.gguf\n\n[dup-keep]\nmodel = /models/dup-keep.gguf\n\n[dup-keep]\nmodel = /models/dup-keep.gguf\n\n[put-removed]\nmodel = /models/put-removed.gguf\n",
    )
    .unwrap();

    // 1. PUT models-ini repairs duplicate [dup-keep] AND removes [put-removed] -> recorded!
    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let rev = format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
    let _g = writes.lock().await;
    let Outcome::Json(st_put, body_put) = writes.replace_models_ini(
        "[my-alias]\nmodel = /models/real-stem.gguf\n\n[dup-keep]\nmodel = /models/dup-keep.gguf\n",
        Some(&model_files::json::Value::Str(rev)),
        false,
        None,
    ) else {
        panic!("expected json from replace_models_ini");
    };
    assert_eq!(st_put, 200);
    let rev2 = serde_json::from_slice::<V>(&body_put).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    // 2. Delete [my-alias] (which points at real-stem.gguf)
    let Outcome::Json(st_del, _) = writes.delete("my-alias", &rev2) else {
        panic!("expected json from delete");
    };
    assert_eq!(st_del, 200);
    drop(_g);
    drop(writes);

    // 3. Simulate restart with a brand-new SectionWrites instance!
    let restarted = SectionWrites::new(&ini, (1024, 2048));
    restarted.set_safe_models(&models);
    let _g2 = restarted.lock().await;

    // Both `put-removed` and `real-stem` (alias case!) must be omitted from unregistered & 409!
    let unreg = unregistered_list(&models, &ini);
    assert!(
        !unreg.contains(&"put-removed".to_owned()),
        "unreg={unreg:?}"
    );
    assert!(!unreg.contains(&"real-stem".to_owned()), "unreg={unreg:?}");
    assert!(matches!(
        restarted.native_defaults("put-removed"),
        Outcome::Json(409, _)
    ));
    assert!(matches!(
        restarted.native_defaults("real-stem"),
        Outcome::Json(409, _)
    ));
    // Non-native safe_defaults(name, plan) must also honour models.removed.json!
    let fake_plan = Plan::Values(crate::section_writes::cfg::Dict::default(), false);
    assert!(matches!(
        restarted.safe_defaults("put-removed", fake_plan),
        Outcome::Json(409, _)
    ));

    // 4. Explicit save_section clears the removal entry (by name or file)
    let rev3 = format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
    let save_body = model_files::json::parse(&format!(
        r#"{{"baseRevision":"{rev3}","values":{{"model":"/models/put-removed.gguf"}}}}"#
    ))
    .unwrap();
    let parsed_body = crate::section_writes::section_body("put-removed", &save_body).unwrap();
    let Outcome::Json(st_save, _) = restarted.save_section("put-removed", &save_body, &parsed_body)
    else {
        panic!("expected json from save_section");
    };
    assert_eq!(st_save, 200);
    let rem_store = crate::sections::removed::load_for_write(&ini).unwrap();
    assert!(
        !rem_store.entries.iter().any(|e| e.name == "put-removed"),
        "save_section must clear put-removed from models.removed.json"
    );

    // 5. delete() records removal BEFORE forget_role even if forget_role fails!
    let rev4 = format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
    let add_body = model_files::json::parse(&format!(
        r#"{{"baseRevision":"{rev4}","values":{{"model":"/models/role-fail.gguf"}}}}"#
    ))
    .unwrap();
    let parsed_add = crate::section_writes::section_body("role-fail", &add_body).unwrap();
    let Outcome::Json(200, body_rf) = restarted.save_section("role-fail", &add_body, &parsed_add)
    else {
        panic!("expected 200 adding role-fail");
    };
    let rev5 = serde_json::from_slice::<V>(&body_rf).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    // Make models.roles.json a directory so forget_role fails!
    std::fs::create_dir(models.join("models.roles.json")).unwrap();
    let _ = restarted.delete("role-fail", &rev5);
    let _ = std::fs::remove_dir(models.join("models.roles.json"));
    let rem_after = crate::sections::removed::load_for_write(&ini).unwrap();
    assert!(
        rem_after.entries.iter().any(|e| e.name == "role-fail"),
        "delete() must record removal even if forget_role fails"
    );
}

/// noevia#4265 R67 Items 4, 5, 6: access::Root fail-closed on corrupt/escaping held/removed files,
/// unified (dev,ino) + `md` key + metadata keys (eagle.*/medusa.*/mtp arch) + garbage GGUF +
/// exact-matched-file regression (two GGUFs in one dir).
#[tokio::test]
async fn r67_items4_5_6_root_fail_closed_md_hardlink_meta_keys_garbage_and_two_ggufs_in_dir() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let sub = models.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );

    // Exact-matched-file regression: two GGUFs in one dir (`alpha.gguf` and `beta.gguf`)
    std::fs::write(sub.join("alpha.gguf"), &llama).unwrap();
    std::fs::write(sub.join("beta.gguf"), &llama).unwrap();

    // `md` short key + hardlink (dev, ino) claim
    std::fs::write(models.join("main.gguf"), &llama).unwrap();
    std::fs::write(models.join("aux-orig.gguf"), &llama).unwrap();
    std::fs::hard_link(models.join("aux-orig.gguf"), models.join("aux-link.gguf")).unwrap();

    // Separate metadata key tests: eagle.*, medusa.*, mtp arch, and garbage/truncated GGUF
    std::fs::write(
        models.join("neutral-k1.gguf"),
        synth_gguf(&[("general.architecture", "llama")], &[("eagle.layers", 2)]),
    )
    .unwrap();
    std::fs::write(
        models.join("neutral-k2.gguf"),
        synth_gguf(&[("general.architecture", "llama")], &[("medusa.heads", 4)]),
    )
    .unwrap();
    std::fs::write(
        models.join("neutral-k3.gguf"),
        synth_gguf(&[("general.architecture", "mtp")], &[]),
    )
    .unwrap();
    std::fs::write(
        models.join("garbage-trunc.gguf"),
        b"GGUF\x03\x00\x00\x00trunc",
    )
    .unwrap();

    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[main]\nmodel = /models/main.gguf\nmd = /models/aux-orig.gguf\n",
    )
    .unwrap();

    // GET unregistered uses unified ClaimSet ((dev,ino) + md) and GGUF draft check
    let unreg = unregistered_list(&models, &ini);
    assert!(!unreg.contains(&"aux-orig".to_owned()));
    assert!(
        !unreg.contains(&"aux-link".to_owned()),
        "hardlink to md-claimed file must be excluded"
    );
    assert!(!unreg.contains(&"neutral-k1".to_owned()));
    assert!(!unreg.contains(&"neutral-k2".to_owned()));
    assert!(!unreg.contains(&"neutral-k3".to_owned()));
    assert!(
        unreg.contains(&"garbage-trunc".to_owned()),
        "garbage GGUF is not falsely treated as draft"
    );
    assert!(unreg.contains(&"beta".to_owned()));

    // safe-defaults matches GET unregistered identically
    assert!(matches!(
        plan(&models, &ini, "aux-link").unwrap(),
        Plan::Refused(409, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "neutral-k1").unwrap(),
        Plan::Refused(400, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "neutral-k2").unwrap(),
        Plan::Refused(400, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "neutral-k3").unwrap(),
        Plan::Refused(400, _)
    ));
    assert!(matches!(
        plan(&models, &ini, "garbage-trunc").unwrap(),
        Plan::Values(_, _)
    ));

    // Two GGUFs in one dir: `beta` must point at `sub/beta.gguf`, NEVER `sub/alpha.gguf`!
    let Plan::Values(beta_vals, _) = plan(&models, &ini, "beta").unwrap() else {
        panic!("expected Values for beta");
    };
    assert_eq!(beta_vals.get("model"), Some("/models/sub/beta.gguf"));

    // Item 4: corrupt models.removed.json fails closed identically in BOTH GET and safe-defaults!
    std::fs::write(models.join("models.removed.json"), b"{not valid json").unwrap();
    let reader = Files::new(&models, &ini).unwrap();
    assert!(
        reader.response(None, false).is_err(),
        "GET must fail closed on corrupt models.removed.json"
    );
    assert!(
        plan(&models, &ini, "beta").is_err(),
        "safe-defaults must fail closed on corrupt models.removed.json"
    );
    std::fs::remove_file(models.join("models.removed.json")).unwrap();

    // Item 4: symlink-escaping models.held.ini fails closed identically in BOTH GET and safe-defaults!
    let outside = dir.path().join("outside.ini");
    std::fs::write(&outside, "[beta]\n").unwrap();
    std::os::unix::fs::symlink(&outside, models.join("models.held.ini")).unwrap();
    let reader2 = Files::new(&models, &ini).unwrap();
    assert!(
        reader2.response(None, false).is_err(),
        "GET must fail closed on escaping models.held.ini"
    );
    assert!(
        plan(&models, &ini, "beta").is_err(),
        "safe-defaults must fail closed on escaping models.held.ini"
    );
}

/// noevia#4265 R71 Item 1: RemovedEntry.files holds ONLY primary model + split parts, never
/// shared mmproj or model-draft. Two sections sharing an mmproj keep the deleted section removed
/// after a sibling save or PUT; deleting a section with a model-draft never marks the draft removed.
#[tokio::test]
async fn r71_item1_primary_only_shared_mmproj_and_model_draft_not_marked_removed() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    for f in [
        "sec-a.gguf",
        "sec-b.gguf",
        "shared-mmproj.gguf",
        "aux-helper.gguf",
    ] {
        std::fs::write(models.join(f), &llama).unwrap();
    }
    let ini = models.join("models.ini");
    std::fs::write(
        &ini,
        "[sec-a]\nmodel = /models/sec-a.gguf\nmmproj = /models/shared-mmproj.gguf\nmodel-draft = /models/aux-helper.gguf\n\n[sec-b]\nmodel = /models/sec-b.gguf\nmmproj = /models/shared-mmproj.gguf\n",
    )
    .unwrap();

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let rev = format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
    let _g = writes.lock().await;
    let Outcome::Json(200, body_del) = writes.delete("sec-a", &rev) else {
        panic!("expected 200 deleting sec-a");
    };
    let rev2 = serde_json::from_slice::<V>(&body_del).unwrap()["revision"]
        .as_str()
        .unwrap()
        .to_owned();

    // RemovedEntry for sec-a must contain ONLY sec-a.gguf (not shared-mmproj or aux-helper)
    let store = crate::sections::removed::load_for_write(&ini).unwrap();
    let entry = store.entries.iter().find(|e| e.name == "sec-a").unwrap();
    let paths: Vec<&str> = entry.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["sec-a.gguf"]);

    // Saving sibling [sec-b] (which shares shared-mmproj.gguf) must NOT clear [sec-a]!
    let save_b = model_files::json::parse(&format!(
        r#"{{"baseRevision":"{rev2}","values":{{"model":"/models/sec-b.gguf","mmproj":"/models/shared-mmproj.gguf"}}}}"#
    ))
    .unwrap();
    let parsed_b = crate::section_writes::section_body("sec-b", &save_b).unwrap();
    let Outcome::Json(200, _) = writes.save_section("sec-b", &save_b, &parsed_b) else {
        panic!("expected 200 saving sec-b");
    };
    assert!(
        matches!(writes.native_defaults("sec-a"), Outcome::Json(409, _)),
        "sec-a must stay removed after sibling save with shared mmproj"
    );

    // aux-helper was NOT marked removed when sec-a was deleted, so it can now be registered!
    assert!(
        matches!(writes.native_defaults("aux-helper"), Outcome::Json(200, _)),
        "deleting sec-a must not mark its model-draft file as removed"
    );
}

/// noevia#4265 R71 Items 2 & 3: delete -> clear on download start (`POST /api/v1/downloads` /
/// `noevia-model add`) -> section created; non-native `safe_defaults` honours `models.held.ini`
/// and returns 503 on corrupt `models.removed.json`; `operator_removed` code returned on 409.
#[tokio::test]
async fn r71_items2_3_redownload_clears_removal_and_non_native_checks_held_and_corrupt_503() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    std::fs::create_dir(&models).unwrap();
    let llama = synth_gguf(
        &[("general.architecture", "llama")],
        &[("llama.context_length", 8192)],
    );
    std::fs::write(models.join("redl-model.gguf"), &llama).unwrap();
    std::fs::write(models.join("held-non-native.gguf"), &llama).unwrap();
    let ini = models.join("models.ini");
    std::fs::write(&ini, "[redl-model]\nmodel = /models/redl-model.gguf\n").unwrap();

    let writes = SectionWrites::new(&ini, (1024, 2048));
    writes.set_safe_models(&models);
    let rev = format!("{:x}", Sha256::digest(std::fs::read(&ini).unwrap()));
    let _g = writes.lock().await;
    let Outcome::Json(200, _) = writes.delete("redl-model", &rev) else {
        panic!("expected 200 deleting redl-model");
    };

    // Refused with 409 AND code == "operator_removed"
    let Outcome::Json(st_blk, body_blk) = writes.native_defaults("redl-model") else {
        panic!("expected json 409");
    };
    assert_eq!(st_blk, 409);
    let blk_json: V = serde_json::from_slice(&body_blk).unwrap();
    assert_eq!(blk_json["code"].as_str(), Some("operator_removed"));

    // Operator starts a download (or `noevia-model add`): clears the removal -> safe-defaults 200!
    writes.clear_removed_for_download("redl-model.gguf");
    let Outcome::Json(st_ok, _) = writes.native_defaults("redl-model") else {
        panic!("expected json 200 after re-download clear");
    };
    assert_eq!(st_ok, 200);

    // Non-native safe_defaults honours models.held.ini (409)
    std::fs::write(
        models.join("models.held.ini"),
        "[held-non-native]\nmodel = /models/held-non-native.gguf\n",
    )
    .unwrap();
    let fake_plan = Plan::Values(crate::section_writes::cfg::Dict::default(), false);
    assert!(matches!(
        writes.safe_defaults("held-non-native", fake_plan),
        Outcome::Json(409, _)
    ));
    std::fs::remove_file(models.join("models.held.ini")).unwrap();

    // Non-native safe_defaults returns 503 on corrupt models.removed.json
    std::fs::write(models.join("models.removed.json"), b"{corrupt").unwrap();
    let fake_plan2 = Plan::Values(crate::section_writes::cfg::Dict::default(), false);
    assert!(matches!(
        writes.safe_defaults("held-non-native", fake_plan2),
        Outcome::Json(503, _)
    ));
}

/// noevia#4265 R71 Items 4 & 5:
/// - <= 2 GiB draft-pattern name with llama metadata -> refused 400
/// - > 2 GiB with dflash only (no tap<N>) AND > 2 GiB with tap0 only (no dflash) -> both offered
/// - Sharded > 2 GiB Eagle2-9B-00001-of-00002 -> GET unregistered and POST safe-defaults agree
/// - 1,000-entry cap AND INI_CAP byte-cap eviction with long paths
#[tokio::test]
async fn r71_items4_5_size_boundaries_sharded_large_eagle_and_ledger_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path().join("models");
    let sharded = models.join("Eagle2-9B");
    std::fs::create_dir_all(&sharded).unwrap();
    let full_model = synth_gguf(
        &[("general.architecture", "llama"), ("general.type", "model")],
        &[("llama.context_length", 8192)],
    );
    let over_2gib: u64 = 2 * 1024 * 1024 * 1024 + 4096;

    // <= 2 GiB name pattern with llama metadata -> refused 400
    std::fs::write(models.join("Eagle2-small.gguf"), &full_model).unwrap();

    // > 2 GiB with dflash only (no tap<N>) and > 2 GiB with tap0 only (no dflash) -> both offered
    for name in ["Qwen-DFlash2-9B.gguf", "Qwen-tap0-9B.gguf"] {
        let p = models.join(name);
        std::fs::write(&p, &full_model).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .set_len(over_2gib)
            .unwrap();
    }

    // Sharded > 2 GiB Eagle2-9B-00001-of-00002 + part 2
    let p1 = sharded.join("Eagle2-9B-00001-of-00002.gguf");
    std::fs::write(&p1, &full_model).unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&p1)
        .unwrap()
        .set_len(over_2gib)
        .unwrap();
    std::fs::write(sharded.join("Eagle2-9B-00002-of-00002.gguf"), &full_model).unwrap();

    let ini = models.join("models.ini");
    std::fs::write(&ini, "").unwrap();

    let unreg = unregistered_list(&models, &ini);
    assert!(!unreg.contains(&"Eagle2-small".to_owned()));
    assert!(matches!(
        plan(&models, &ini, "Eagle2-small").unwrap(),
        Plan::Refused(400, _)
    ));
    for stem in ["Qwen-DFlash2-9B", "Qwen-tap0-9B", "Eagle2-9B"] {
        assert!(
            unreg.contains(&stem.to_owned()),
            "{stem} must be in unregistered, got {unreg:?}"
        );
        assert!(
            matches!(plan(&models, &ini, stem).unwrap(), Plan::Values(_, _)),
            "{stem} must be accepted by safe-defaults"
        );
    }

    // 1,000-entry cap eviction
    let mut store = crate::sections::removed::RemovedStore::default();
    for i in 0..1005 {
        store.record(crate::sections::removed::RemovedEntry {
            name: format!("sec-{i}"),
            files: vec![],
        });
    }
    assert_eq!(store.entries.len(), 1000);
    assert_eq!(store.entries.first().unwrap().name, "sec-5");
    assert_eq!(store.entries.last().unwrap().name, "sec-1004");

    // INI_CAP byte-cap eviction with long paths
    let mut big = crate::sections::removed::RemovedStore::default();
    let long_seg = "a".repeat(4000);
    for i in 0..350 {
        big.record(crate::sections::removed::RemovedEntry {
            name: format!("long-{i}"),
            files: vec![crate::sections::removed::RemovedFile {
                path: format!("{long_seg}/model-{i}.gguf"),
                dev: Some(1),
                ino: Some(i as u64),
            }],
        });
    }
    crate::sections::removed::write_atomic(&ini, &mut big).unwrap();
    let written = std::fs::read(models.join("models.removed.json")).unwrap();
    assert!(
        written.len() <= INI_CAP,
        "models.removed.json must never exceed INI_CAP (got {})",
        written.len()
    );
    assert!(
        big.entries.len() < 350,
        "oldest entries must have been evicted"
    );
    assert_eq!(big.entries.last().unwrap().name, "long-349");
}
