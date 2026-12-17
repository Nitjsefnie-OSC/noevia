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
/// Project the intentional noevia#4021 divergence (`ngl = 999` -> `ngl = auto`)
/// onto the historical Python oracle fixture without mutating the fixture bytes.
fn project_4021_json(mut value: V) -> V {
    for key in ["values", "section"] {
        if let Some(obj) = value.get_mut(key).and_then(V::as_object_mut) {
            if obj.get("ngl").and_then(V::as_str) == Some("999") {
                obj.insert("ngl".to_owned(), V::String("auto".to_owned()));
            }
        }
    }
    value
}

fn project_4021_ini(ini: &str, added_sections: &[String]) -> String {
    let mut out = String::with_capacity(ini.len());
    let mut in_added = false;
    for chunk in ini.split_inclusive('\n') {
        let trimmed = chunk.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let name = &trimmed[1..trimmed.len() - 1];
            in_added = added_sections.iter().any(|s| s == name);
        }
        if in_added && trimmed == "ngl = 999" {
            let ending = if chunk.ends_with('\n') { "\n" } else { "" };
            out.push_str("ngl = auto");
            out.push_str(ending);
        } else {
            out.push_str(chunk);
        }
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
