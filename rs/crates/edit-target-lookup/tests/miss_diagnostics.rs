//! Unit and integration tests for read-only `project_replace_text` miss diagnostics
//! (`edit_target_lookup::miss_diag` and `edit_target_lookup::inapp::prepare_with_hints`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use edit_target_lookup::inapp::{error_result, prepare, prepare_with_hints, Prepared};
use edit_target_lookup::miss_diag::{
    diagnose_miss, format_not_found, parse_env_flag, MissHint, MAX_DIAG_BYTES, MAX_DIAG_LINES,
    MAX_ERROR_UTF16_UNITS,
};
use edit_target_lookup::target_digest;
use js_json::JValue;

fn make_project(fname: &str, content: &str) -> (JValue, String) {
    let project = JValue::obj([
        ("id", JValue::Str("proj-1".into())),
        ("projectFolder", JValue::Str("Noevia Projects/demo".into())),
        (
            "files",
            JValue::Arr(vec![JValue::obj([
                ("name", JValue::Str(fname.into())),
                ("content", JValue::Str(content.into())),
            ])]),
        ),
    ]);
    // Files under a project folder without an explicit upload path are adopted to `<folder>/Text/<name>`.
    let target = format!("Noevia Projects/demo/Text/{fname}");
    let pin = target_digest(&target, Some("acct-1"));
    (project, pin)
}

fn inline_content(file: &JValue) -> String {
    file.get("content").as_str().unwrap_or_default().to_owned()
}

fn replace_args(fname: &str, find: &str, replace: &str, expected: Option<f64>) -> JValue {
    let mut fields = vec![
        ("name".to_owned(), JValue::Str(fname.into())),
        ("find".to_owned(), JValue::Str(find.into())),
        ("replace".to_owned(), JValue::Str(replace.into())),
    ];
    if let Some(n) = expected {
        fields.push(("expectedCount".to_owned(), JValue::Num(n)));
    }
    JValue::Obj(fields)
}

fn answer_text(prepared: &Prepared) -> String {
    match prepared {
        Prepared::Answer(val) => {
            assert_eq!(val.get("isError"), &JValue::Bool(true));
            let JValue::Arr(items) = val.get("content") else {
                panic!("expected content array, got {val:?}");
            };
            items[0].get("text").as_str().unwrap().to_owned()
        }
        other => panic!("expected Prepared::Answer (zero writes), got {other:?}"),
    }
}

#[test]
fn env_flag_is_strictly_one_only() {
    assert!(!parse_env_flag(None));
    assert!(!parse_env_flag(Some("")));
    assert!(!parse_env_flag(Some("0")));
    assert!(!parse_env_flag(Some("false")));
    assert!(!parse_env_flag(Some("true")));
    assert!(!parse_env_flag(Some("yes")));
    assert!(!parse_env_flag(Some(" 1")));
    assert!(!parse_env_flag(Some("1 ")));
    assert!(!parse_env_flag(Some("2")));
    assert!(parse_env_flag(Some("1")));
}

#[test]
fn off_by_default_preserves_exact_legacy_refusal_message() {
    let current = "line1\r\nline2\r\nline3\r\n";
    let find = "line1\nline2";
    let (project, pin) = make_project("notes.txt", current);
    let args = replace_args("notes.txt", find, "changed", None);

    let want = "ERROR: that exact text is not in \"notes.txt\", so nothing was changed";

    // Explicit hints_enabled = false.
    let disabled = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        false,
    );
    assert_eq!(answer_text(&disabled), want);

    // Pure formatter with hints disabled across all non-"1" flag values.
    for raw in [None, Some(""), Some("0"), Some("false"), Some("true")] {
        let msg = format_not_found("notes.txt", current, find, 1, parse_env_flag(raw));
        assert_eq!(
            msg,
            "that exact text is not in \"notes.txt\", so nothing was changed"
        );
    }

    // Default `prepare` when env var is not set to "1" matches legacy verbatim.
    if std::env::var("NOEVIA_EDIT_MISS_HINTS").ok().as_deref() != Some("1") {
        let default_res = prepare(
            "project_replace_text",
            &args,
            Some(&project),
            Some("acct-1"),
            Some(&pin),
            &inline_content,
        );
        assert_eq!(answer_text(&default_res), want);
    }
}

#[test]
fn crlf_file_vs_lf_find_emits_crlf_hint_with_zero_writes() {
    let current = "alpha\r\nbeta\r\ngamma\r\n";
    let find = "alpha\nbeta";
    assert_eq!(
        diagnose_miss(current, find, 1),
        Some(MissHint::CrlfMismatch)
    );

    let (project, pin) = make_project("win.txt", current);
    let args = replace_args("win.txt", find, "ALPHA\nBETA", None);
    let res = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(
        answer_text(&res),
        "ERROR: that exact text is not in \"win.txt\", so nothing was changed (matches if line endings use CRLF '\\r\\n')"
    );
}

#[test]
fn lf_file_vs_crlf_find_emits_lf_hint_with_zero_writes() {
    let current = "alpha\nbeta\ngamma\n";
    let find = "alpha\r\nbeta";
    assert_eq!(diagnose_miss(current, find, 1), Some(MissHint::LfMismatch));

    let (project, pin) = make_project("unix.txt", current);
    let args = replace_args("unix.txt", find, "ALPHA\nBETA", None);
    let res = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(
        answer_text(&res),
        "ERROR: that exact text is not in \"unix.txt\", so nothing was changed (matches if line endings use LF '\\n')"
    );
}

#[test]
fn line_ending_hint_respects_expected_count_and_mixed_files() {
    // Two occurrences in CRLF file: expected=2 matches, expected=1 does not emit CRLF hint.
    let dup_crlf = "dup_line_one\r\ndup_line_two\r\nsep\r\ndup_line_one\r\ndup_line_two\r\n";
    let lf_find = "dup_line_one\ndup_line_two";
    assert_eq!(
        diagnose_miss(dup_crlf, lf_find, 2),
        Some(MissHint::CrlfMismatch)
    );
    assert_ne!(
        diagnose_miss(dup_crlf, lf_find, 1),
        Some(MissHint::CrlfMismatch)
    );

    // Mixed file where the target span itself uses LF while another section uses CRLF.
    let mixed = "header\r\nalpha\nbeta\n";
    assert_eq!(
        diagnose_miss(mixed, "alpha\r\nbeta", 1),
        Some(MissHint::LfMismatch)
    );
}

#[test]
fn indentation_and_whitespace_mismatch_reports_exact_1_based_line_with_zero_writes() {
    let current_spaces = "\
// header
fn outer() {
    fn inner_target() {
        let value = compute_total(42);
        value + 1
    }
}
";
    let find_two_spaces = "\
  fn inner_target() {
    let value = compute_total(42);
    value + 1
  }";
    assert_eq!(
        diagnose_miss(current_spaces, find_two_spaces, 1),
        Some(MissHint::WhitespaceNearLine(3))
    );

    let (project, pin) = make_project("code.md", current_spaces);
    let args = replace_args("code.md", find_two_spaces, "replaced", None);
    let res = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(
        answer_text(&res),
        "ERROR: that exact text is not in \"code.md\", so nothing was changed (differs only in indentation/whitespace near line 3)"
    );

    // Tab-indented file vs space-indented find with trailing spaces.
    let current_tabs = "line 1\n\n\t\tlet result = run_pipeline();\t\n\t\tfinish(result);\n";
    let find_spaces = "  let result = run_pipeline();\n  finish(result);   ";
    assert_eq!(
        diagnose_miss(current_tabs, find_spaces, 1),
        Some(MissHint::WhitespaceNearLine(3))
    );
}

#[test]
fn patience_anchor_finds_longest_unique_line_and_ignores_short_boilerplate() {
    let current = "\
fn process_items(items: &[u32]) -> u32 {
    let mut running_sum = 0u32;
    for item in items {
        running_sum += transform_item_value(*item);
    }
    return;
}
";
    // 1-word drift on line 4 (`transform_other_value` instead of `transform_item_value`).
    let find_drifted = "\
fn process_items(items: &[u32]) -> u32 {
    let mut running_sum = 0u32;
    for item in items {
        running_sum += transform_other_value(*item);
    }
    return;
}";
    // Longest unique trimmed line in `find_drifted` that occurs once in `current` is line 1:
    // "fn process_items(items: &[u32]) -> u32 {" (40 chars > 27 chars on line 2).
    assert_eq!(
        diagnose_miss(current, find_drifted, 1),
        Some(MissHint::PatienceAnchorAtLine(1))
    );

    let (project, pin) = make_project("algo.md", current);
    let args = replace_args("algo.md", find_drifted, "replaced", None);
    let res = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(
        answer_text(&res),
        "ERROR: that exact text is not in \"algo.md\", so nothing was changed (closest anchor found at line 1)"
    );

    // Short boilerplate lines (< 8 non-whitespace chars) like `{`, `}`, `return;`, `else {`
    // must NEVER produce a misleading Patience anchor even when unique in `current`.
    let boilerplate_only_overlap = "\
fn unrelated_name() {
    something_completely_different();
    return;
}
";
    let file_with_unique_boilerplate = "\
fn actual_function() {
    real_work_here();
    return;
}
";
    assert_eq!(
        diagnose_miss(file_with_unique_boilerplate, boilerplate_only_overlap, 1),
        None
    );
}

#[test]
fn unrelated_find_and_ambiguous_repeated_lines_emit_no_hint() {
    let current = "\
fn first_block() {
    let repeated_anchor_line = compute_value();
    alpha_step();
}

fn second_block() {
    let repeated_anchor_line = compute_value();
    beta_step();
}
";
    // Completely unrelated text -> None.
    assert_eq!(
        diagnose_miss(current, "nothing here matches anything in the file", 1),
        None
    );

    // Only overlapping line is `repeated_anchor_line`, which occurs twice -> NOT unique -> None.
    let ambiguous_find = "\
    let repeated_anchor_line = compute_value();
    gamma_step();";
    assert_eq!(diagnose_miss(current, ambiguous_find, 1), None);

    // Ambiguous whitespace-only match (appears twice in `current`) -> None.
    let repeated_block = "let repeated_anchor_line = compute_value();";
    assert_eq!(diagnose_miss(current, repeated_block, 1), None);

    // Overlapping repeated lines (`a, a` inside `a, a, a`) -> ambiguous -> None.
    let overlapping = "  duplicate_long_line_here();\n  duplicate_long_line_here();\n  duplicate_long_line_here();\n";
    let overlapping_find = "duplicate_long_line_here();\nduplicate_long_line_here();";
    assert_eq!(diagnose_miss(overlapping, overlapping_find, 1), None);

    // When diagnose_miss returns None, format_not_found emits verbatim base message even with hints enabled.
    let (project, pin) = make_project("dup.md", current);
    let args = replace_args("dup.md", ambiguous_find, "x", None);
    let res = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(
        answer_text(&res),
        "ERROR: that exact text is not in \"dup.md\", so nothing was changed"
    );
}

#[test]
fn bounded_caps_empty_inputs_unicode_and_zero_content_leakage() {
    // Empty inputs & expected == 0.
    assert_eq!(diagnose_miss("abc", "", 1), None);
    assert_eq!(diagnose_miss("", "abc", 1), None);
    assert_eq!(diagnose_miss("abc\r\ndef", "abc\ndef", 0), None);

    // Oversized current (> 512 KiB) returns None without panicking.
    let big_current = format!("{}\r\ntarget_line_alpha\r\n", "a".repeat(MAX_DIAG_BYTES));
    assert!(big_current.len() > MAX_DIAG_BYTES);
    assert_eq!(diagnose_miss(&big_current, "target_line_alpha\n", 1), None);

    // Oversized find (> 512 KiB) returns None without panicking.
    let big_find = "b".repeat(MAX_DIAG_BYTES + 1);
    assert_eq!(diagnose_miss("small file\n", &big_find, 1), None);

    // Excess lines (> MAX_DIAG_LINES) returns None even when byte length < MAX_DIAG_BYTES.
    let mut many_lines = String::with_capacity((MAX_DIAG_LINES + 5) * 2);
    for _ in 0..=MAX_DIAG_LINES {
        many_lines.push_str("x\n");
    }
    assert!(many_lines.len() < MAX_DIAG_BYTES);
    assert_eq!(diagnose_miss(&many_lines, "x\r\n", 1), None);

    // Multi-byte UTF-8 Unicode lines (CJK, emoji, accented characters) work cleanly.
    let unicode_current =
        "第一行コメント\n    let greeting = \"こんにちは 🌍 café\";\n    let next_step = 42;\n";
    let unicode_find_ws = "  let greeting = \"こんにちは 🌍 café\";\n  let next_step = 42;";
    assert_eq!(
        diagnose_miss(unicode_current, unicode_find_ws, 1),
        Some(MissHint::WhitespaceNearLine(2))
    );
    let unicode_find_drift = "    let greeting = \"こんにちは 🌍 café\";\n    let next_step = 99;";
    assert_eq!(
        diagnose_miss(unicode_current, unicode_find_drift, 1),
        Some(MissHint::PatienceAnchorAtLine(2))
    );

    // Zero leakage: secret tokens in file/find NEVER appear in any diagnostic message.
    let secret = "SUPER_SECRET_CREDENTIAL_987654321";
    let cases = [
        (
            format!("{secret}\r\nsecond_line_xyz\r\n"),
            format!("{secret}\nsecond_line_xyz"),
        ),
        (
            format!("    const KEY = \"{secret}\";\n"),
            format!("  const KEY = \"{secret}\";"),
        ),
        (
            format!("const KEY = \"{secret}\";\nlet untouched_val = 1;\n"),
            format!("const KEY = \"{secret}\";\nlet untouched_val = 2;"),
        ),
    ];
    for (cur, fnd) in cases {
        let hint = diagnose_miss(&cur, &fnd, 1).expect("expected a structural hint");
        let suffix = hint.suffix();
        assert!(!suffix.contains(secret), "hint leaked secret: {suffix}");
        let msg = format_not_found("secrets.env", &cur, &fnd, 1, true);
        assert!(!msg.contains(secret), "message leaked secret: {msg}");
    }
}

#[test]
fn exact_match_and_multi_match_parity_untouched_regardless_of_flag() {
    // 1. Exact single match (`found == 1 == expected`): identical Prepared::Write.
    let current = "line1\n    let target = 1;\nline3\n";
    let (project, pin) = make_project("exact.md", current);
    let args = replace_args(
        "exact.md",
        "    let target = 1;",
        "    let target = 2;",
        None,
    );
    let off = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        false,
    );
    let on = prepare_with_hints(
        "project_replace_text",
        &args,
        Some(&project),
        Some("acct-1"),
        Some(&pin),
        &inline_content,
        true,
    );
    assert_eq!(off, on);
    match on {
        Prepared::Write(w) => {
            assert_eq!(w.text, "line1\n    let target = 2;\nline3\n");
            assert_eq!(
                w.success,
                "Replaced 1 occurrence in \"Noevia Projects/demo/Text/exact.md\"."
            );
        }
        other => panic!("expected Prepared::Write, got {other:?}"),
    }

    // 2. Ambiguous multi-match (`found == 2`, `expected == 1`): identical refusal, no hint.
    let dup_current = "repeat\nrepeat\n";
    let (dup_project, dup_pin) = make_project("dup.txt", dup_current);
    let dup_args = replace_args("dup.txt", "repeat", "once", Some(1.0));
    let off_dup = prepare_with_hints(
        "project_replace_text",
        &dup_args,
        Some(&dup_project),
        Some("acct-1"),
        Some(&dup_pin),
        &inline_content,
        false,
    );
    let on_dup = prepare_with_hints(
        "project_replace_text",
        &dup_args,
        Some(&dup_project),
        Some("acct-1"),
        Some(&dup_pin),
        &inline_content,
        true,
    );
    assert_eq!(off_dup, on_dup);
    assert_eq!(
        answer_text(&on_dup),
        "ERROR: expected 1 match but found 2 in \"dup.txt\", so nothing was changed"
    );
}

#[test]
fn whitespace_mismatch_preserves_blank_lines_and_exact_starting_line() {
    // Extra blank line inside `find` must NOT falsely claim whitespace-only mismatch.
    assert_eq!(diagnose_miss("a\nb\n", "a\n\nb", 1), None);

    // Separating blank lines in `current` absent from `find` must NOT falsely claim
    // indentation/whitespace-only mismatch.
    assert_eq!(
        diagnose_miss("fn a() {}\n\n\n\nfn b() {}\n", "fn a() {}\nfn b() {}", 1),
        None
    );

    // Extra trailing blank line in `find` must NOT falsely claim whitespace-only mismatch.
    assert_eq!(diagnose_miss("a\nb\n", "a\nb\n\n", 1), None);

    // Leading blank lines in `find` and `current` preserve exact 1-based start line (1, not 3).
    assert_eq!(
        diagnose_miss("\n\n    a\n    b\n", "\n\n  a\n  b", 1),
        Some(MissHint::WhitespaceNearLine(1))
    );

    // A whitespace-only blank line differing only in horizontal spaces still matches accurately.
    assert_eq!(
        diagnose_miss("line 1\n   \n    a\n", "line 1\n\n    a", 1),
        Some(MissHint::WhitespaceNearLine(1))
    );

    // All-blank `find` never emits a whitespace hint.
    assert_eq!(diagnose_miss("a\n   \n\t\nb\n", "   \n\t\n", 1), None);
}

#[test]
fn whitespace_mismatch_respects_expected_count_and_requires_real_horizontal_diff() {
    // expected == 2 on a single whitespace-shifted occurrence must NOT emit WhitespaceNearLine.
    assert_ne!(
        diagnose_miss("    alpha\n    beta\n", "  alpha\n  beta", 2),
        Some(MissHint::WhitespaceNearLine(1))
    );
    assert_eq!(
        diagnose_miss("    alpha\n    beta\n", "  alpha\n  beta", 2),
        None
    );

    // expected == 2 on a single CRLF occurrence must NOT fall through to WhitespaceNearLine.
    let crlf_expected_2 = diagnose_miss(
        "dup_line_one\r\ndup_line_two\r\n",
        "dup_line_one\ndup_line_two",
        2,
    );
    assert_ne!(crlf_expected_2, Some(MissHint::CrlfMismatch));
    assert_ne!(crlf_expected_2, Some(MissHint::WhitespaceNearLine(1)));

    // Trailing EOF newline difference with identical horizontal whitespace must NOT emit
    // WhitespaceNearLine.
    assert_eq!(diagnose_miss("alpha\nbeta", "alpha\nbeta\n", 1), None);
}

#[test]
fn mixed_crlf_lf_within_target_span_never_emits_false_crlf_or_whitespace_hint() {
    // Mixed CRLF/LF inside target span with LF `find`: converting to CRLF still matches 0 times,
    // so neither CrlfMismatch nor WhitespaceNearLine may be emitted.
    assert_eq!(
        diagnose_miss("alpha\r\nbeta\ngamma\n", "alpha\nbeta\ngamma", 1),
        None
    );

    // Mixed CRLF/LF inside target span with CRLF `find`: converting to LF still matches 0 times
    // and zero horizontal whitespace differs, so neither LfMismatch nor WhitespaceNearLine.
    assert_eq!(
        diagnose_miss("alpha\r\nbeta\ngamma\n", "alpha\r\nbeta\r\ngamma", 1),
        None
    );

    // Direct call where LF `find` already matches verbatim despite unrelated CRLF header.
    assert_eq!(
        diagnose_miss("header\r\nalpha\nbeta\n", "alpha\nbeta", 1),
        None
    );
}

#[test]
fn long_filename_omits_hint_instead_of_clipping_at_300_utf16_units() {
    let long_fname = format!("{}.txt", "a".repeat(246));
    assert_eq!(long_fname.len(), 250);

    let current = "alpha\r\nbeta\r\n";
    let find = "alpha\nbeta";
    let base = format!("that exact text is not in \"{long_fname}\", so nothing was changed");

    // Hints enabled: base + suffix exceeds 300 UTF-16 units, so hint is cleanly omitted.
    let msg_on = format_not_found(&long_fname, current, find, 1, true);
    assert_eq!(msg_on, base);

    // Off-by-default path remains 100% untouched.
    let msg_off = format_not_found(&long_fname, current, find, 1, false);
    assert_eq!(msg_off, base);

    // Boundary check at exact 300 UTF-16 units:
    let overhead = format_not_found("", "", "", 1, false)
        .encode_utf16()
        .count()
        + MissHint::CrlfMismatch.suffix().encode_utf16().count();
    let fit_len = MAX_ERROR_UTF16_UNITS - overhead;
    let fit_fname = format!("{}.txt", "b".repeat(fit_len - 4));
    let msg_fit = format_not_found(&fit_fname, current, find, 1, true);
    assert_eq!(msg_fit.encode_utf16().count(), MAX_ERROR_UTF16_UNITS);
    assert!(msg_fit.ends_with(" (matches if line endings use CRLF '\\r\\n')"));
    let err_fit = error_result(&msg_fit);
    let JValue::Arr(fit_items) = err_fit.get("content") else {
        panic!("expected content array");
    };
    assert_eq!(
        fit_items[0].get("text").as_str().unwrap(),
        format!("ERROR: {msg_fit}")
    );

    // One UTF-16 unit over 300 would clip mid-sentence, so hint is omitted.
    let over_fname = format!("{}.txt", "b".repeat(fit_len - 3));
    let msg_over = format_not_found(&over_fname, current, find, 1, true);
    assert_eq!(
        msg_over,
        format!("that exact text is not in \"{over_fname}\", so nothing was changed")
    );
}

#[test]
fn double_cr_before_lf_preserves_extra_cr_without_normalization_artifact() {
    // Extra `\r` in `\r\r\n` must NOT be silently stripped to match plain `"foo"`.
    assert_eq!(diagnose_miss("foo\r\r\nbar\r\n", "foo\nbar", 1), None);
    assert_eq!(diagnose_miss("foo\r\nbar\r\n", "foo\r\r\nbar", 1), None);
    assert_eq!(
        diagnose_miss("    foo\r\r\n    bar\r\n", "  foo\r\n  bar\r\n", 1),
        None
    );

    // When both sides preserve the literal `\r` and only horizontal indentation differs,
    // WhitespaceNearLine still identifies the line cleanly.
    assert_eq!(
        diagnose_miss("    foo\r\r\n    bar\r\n", "  foo\r\r\n  bar\r\n", 1),
        Some(MissHint::WhitespaceNearLine(1))
    );
}
