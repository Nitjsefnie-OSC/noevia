//! The release qualification is required, not an optional debug-test substitute.
#![allow(clippy::panic)]

const WORKFLOW: &str = include_str!("../../../.github/workflows/ci.yml");
const STEP_NAME: &str = "      - name: Optimized code-actions performance qualification (#1328)";
const STEP_RUN: &str = "        run: cargo test --locked --release -p code-actions --test deep_find --test properties -- --test-threads=1";
/// The only job-level condition allowed: it waits for jobs.changes (runner routing) yet runs whatever
/// that job's result, so only a cancelled workflow run, which skips every job, can stop the job.
const ROUTING_ONLY_IF: &str = "if: ${{ !cancelled() && (github.event_name != 'pull_request' || github.event.pull_request.head.repo.full_name == github.repository) }}";

/// The `rust:` job, up to the next top-level job key.
fn rust_job(workflow: &str) -> Result<&str, String> {
    let (_, rest) = workflow
        .split_once("\n  rust:\n")
        .ok_or("required Rust workspace job missing")?;
    let end = rest
        .match_indices('\n')
        .map(|(at, _)| at + 1)
        .find(|&at| {
            let line = rest.get(at..).unwrap_or("");
            line.starts_with("  ") && !line.starts_with("   ") && !line.starts_with("  #")
        })
        .unwrap_or(rest.len());
    Ok(rest.get(..end).unwrap_or(rest))
}

/// Whether a line of the job uses a YAML anchor (`&name`), alias (`*name`) or merge key (`<<:`), which could
/// bring in a job-level `if:` or `continue-on-error:` without the key appearing at its indent (#3136). The
/// guard reads the workflow as text, so the rust job may use none of them: not after tags (`!!bool *x`),
/// not inside flow collections (`[*x]`, `{ a: *x }`), whatever the spaces or tabs around the colon.
fn yaml_indirection(line: &str) -> bool {
    let item = line.trim_start();
    if item.starts_with('#') {
        return false;
    }
    let item = item.strip_prefix('-').map_or(item, str::trim_start);
    if merge_key(item) || node_indirection(item) {
        return true;
    }
    // `key: <node>`; shell text such as `echo "a: *b"` has no plain key before its colon.
    item.match_indices(':').any(|(at, _)| {
        let value = item.get(at + 1..).unwrap_or("");
        if !value.starts_with([' ', '\t']) {
            return false;
        }
        let before = item.get(..at).unwrap_or("");
        let key = before
            .rsplit(['{', '[', ','])
            .next()
            .unwrap_or(before)
            .trim();
        plain_key(key) && node_indirection(value)
    })
}

fn plain_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '"' | '\''))
}

/// `<<`, then only spaces or tabs, then `:`: a merge key (a heredoc's `<<EOF` or `<<<` is not one).
fn merge_key(item: &str) -> bool {
    item.match_indices("<<").any(|(at, _)| {
        item.get(at + 2..)
            .unwrap_or("")
            .trim_start_matches([' ', '\t'])
            .starts_with(':')
    })
}

/// Skips leading whitespace and tags (`!tag`, `!!bool`).
fn skip_tags(mut node: &str) -> &str {
    loop {
        node = node.trim_start();
        if !node.starts_with('!') {
            return node;
        }
        node = node
            .find([' ', '\t'])
            .map_or("", |at| node.get(at..).unwrap_or(""));
    }
}

/// A node that is anchored or an alias, or a flow collection with one after any `[`, `{` or `,`.
fn node_indirection(node: &str) -> bool {
    let node = skip_tags(node);
    if node.starts_with(['&', '*']) {
        return true;
    }
    node.starts_with(['[', '{'])
        && node
            .match_indices(['[', '{', ','])
            .any(|(at, _)| skip_tags(node.get(at + 1..).unwrap_or("")).starts_with(['&', '*']))
}

fn check(workflow: &str) -> Result<(), String> {
    let rust = rust_job(workflow)?;
    if let Some(line) = rust.lines().find(|line| yaml_indirection(line)) {
        return Err(format!(
            "Rust job cannot use YAML anchors, aliases or merge keys: {}",
            line.trim()
        ));
    }
    let (_, steps) = rust
        .split_once("    steps:\n")
        .ok_or("Rust job has no steps")?;
    // Job-level keys sit at four spaces wherever they are, before or after the step list.
    let job_keys = rust
        .lines()
        .filter(|line| line.starts_with("    ") && !line.starts_with("     "))
        .map(str::trim_start);
    for line in job_keys {
        let skippable = line.starts_with("if:") && line != ROUTING_ONLY_IF;
        if skippable || line.starts_with("continue-on-error:") {
            return Err(format!(
                "Rust job cannot condition away qualification: {line}"
            ));
        }
    }
    let debug_position = steps
        .find("run: bash tools/gate-fast.sh ci")
        .or_else(|| steps.find("run: cargo test --locked --workspace"))
        .ok_or("debug semantic suite missing")?;
    let lines: Vec<&str> = steps.lines().collect();
    let start = lines
        .iter()
        .position(|line| *line == STEP_NAME)
        .ok_or("mandatory optimized phase missing")?;
    // The step is exactly its name and run lines: no if:, continue-on-error or other key can follow.
    // It ends at the next step or a less-indented key; comments of any indent are not boundaries.
    let body: Vec<&str> = lines
        .iter()
        .skip(start + 1)
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .take_while(|line| line.starts_with("        "))
        .copied()
        .collect();
    if body != [STEP_RUN] {
        return Err(format!("optimized phase must be unconditional: {body:?}"));
    }
    let release_position = steps.find(STEP_NAME).unwrap_or(0);
    if release_position < debug_position {
        return Err("qualification must follow semantic suite".into());
    }
    Ok(())
}

#[test]
fn optimized_performance_phase_is_unconditional_and_covers_both_targets() {
    if let Err(problem) = check(WORKFLOW) {
        panic!("{problem}");
    }
}

fn rejected(workflow: &str, case: &str) -> String {
    match check(workflow) {
        Ok(()) => panic!("guard accepted a workflow that can skip qualification: {case}"),
        Err(problem) => problem,
    }
}

#[test]
fn guard_rejects_conditions_that_can_skip_qualification() {
    let routing = format!("    {ROUTING_ONLY_IF}\n");
    assert!(WORKFLOW.contains(&routing), "fixture drifted");
    let skipping_job_conditions = [
        "    if: ${{ !cancelled() && needs.changes.outputs.full != 'false' }}\n",
        "    if: ${{ always() && github.event_name == 'push' }}\n",
        "    if: false\n",
        "    if: ${{ !cancelled() }}\n    continue-on-error: true\n",
    ];
    for condition in skipping_job_conditions {
        let workflow = WORKFLOW.replacen(&routing, condition, 1);
        let problem = rejected(&workflow, condition);
        assert!(problem.contains("cannot condition away"), "{problem}");
    }
    let step = format!("{STEP_NAME}\n{STEP_RUN}\n");
    for extra in [
        "        if: github.event_name == 'push'\n",
        "        continue-on-error: true\n",
    ] {
        let workflow = WORKFLOW.replacen(&step, &format!("{step}{extra}"), 1);
        let problem = rejected(&workflow, extra);
        assert!(problem.contains("must be unconditional"), "{problem}");
        let workflow = WORKFLOW.replacen(&step, &format!("{STEP_NAME}\n{extra}{STEP_RUN}\n"), 1);
        rejected(&workflow, extra);
    }
    // A comment between the run line and a condition does not end the step.
    for comment in [
        "      # less indented\n",
        "  # far less indented\n",
        "        # as indented\n",
    ] {
        let workflow = WORKFLOW.replacen(
            &step,
            &format!("{step}{comment}        if: github.event_name == 'push'\n"),
            1,
        );
        let problem = rejected(&workflow, comment);
        assert!(problem.contains("must be unconditional"), "{problem}");
    }
    // A job-level key after the step list is still a job-level key.
    let job = rust_job(WORKFLOW).unwrap_or_else(|problem| panic!("{problem}"));
    for trailing in ["    if: false\n", "    continue-on-error: true\n"] {
        let workflow = WORKFLOW.replacen(job, &format!("{job}{trailing}"), 1);
        let problem = rejected(&workflow, trailing);
        assert!(problem.contains("cannot condition away"), "{problem}");
    }
    let missing = WORKFLOW.replacen(&step, "", 1);
    rejected(&missing, "missing phase");
}

/// #3130: comments of any indent inside the qualification step keep it in scope, and a comment in an
/// unconditional step (the qualification or an earlier one) is not mistaken for a condition.
#[test]
fn comments_neither_end_the_step_nor_condition_it() {
    let step = format!("{STEP_NAME}\n{STEP_RUN}\n");
    assert!(WORKFLOW.contains(&step), "fixture drifted");
    for comment in [
        "    # less indented than the step\n",
        "      # at the step's dash\n",
        "# at column zero\n",
        "          # deeper\n",
    ] {
        // A comment, then a conditional key of the same step: still the step's key.
        for key in [
            "        if: github.event_name == 'push'\n",
            "        continue-on-error: true\n",
        ] {
            let workflow = WORKFLOW.replacen(
                &step,
                &format!("{STEP_NAME}\n{STEP_RUN}\n{comment}{key}"),
                1,
            );
            let problem = rejected(&workflow, &format!("{comment}{key}"));
            assert!(problem.contains("must be unconditional"), "{problem}");
            let workflow = WORKFLOW.replacen(
                &step,
                &format!("{STEP_NAME}\n{comment}{key}{STEP_RUN}\n"),
                1,
            );
            rejected(&workflow, &format!("{comment}{key}"));
        }
        // A comment in the otherwise unconditional step, before or after its run line: accepted.
        for body in [
            format!("{STEP_NAME}\n{comment}{STEP_RUN}\n"),
            format!("{STEP_NAME}\n{STEP_RUN}\n{comment}"),
        ] {
            let workflow = WORKFLOW.replacen(&step, &body, 1);
            check(&workflow).unwrap_or_else(|problem| panic!("{comment:?}: {problem}"));
        }
        // A comment in an earlier, unrelated step: accepted, and a condition there is that step's own.
        let Some(at) = WORKFLOW
            .find("run: bash tools/gate-fast.sh ci")
            .or_else(|| WORKFLOW.find("run: cargo test --locked --workspace"))
        else {
            panic!("debug suite missing from the fixture");
        };
        let line_start = WORKFLOW[..at].rfind('\n').map_or(0, |n| n + 1);
        let workflow = format!(
            "{}{comment}{}",
            &WORKFLOW[..line_start],
            &WORKFLOW[line_start..]
        );
        check(&workflow).unwrap_or_else(|problem| panic!("earlier step {comment:?}: {problem}"));
    }
}

/// #3136: an anchor, alias or merge key in the rust job could carry a job-level `if:` or
/// `continue-on-error:` the text scan cannot see, so the guard refuses them.
#[test]
fn guard_refuses_yaml_anchors_aliases_and_merge_keys_in_the_job() {
    let routing = format!("    {ROUTING_ONLY_IF}\n");
    assert!(WORKFLOW.contains(&routing), "fixture drifted");
    for (case, replacement) in [
        ("merge key", format!("{routing}    <<: *skippable\n")),
        (
            "spaced merge key",
            format!("{routing}    << : *skippable\n"),
        ),
        (
            "flow merge key",
            format!("{routing}    env: {{ <<: *skippable }}\n"),
        ),
        (
            "aliased key",
            format!("{routing}    continue-on-error: *yes\n"),
        ),
        (
            "anchored key",
            "    if: &routing ${{ !cancelled() }}\n".to_string(),
        ),
        (
            "aliased mapping",
            format!("{routing}    strategy: *matrix\n"),
        ),
        (
            "aliased flow value",
            format!("{routing}    env: {{ A: 1, B: *b }}\n"),
        ),
        // #3405 review R4.
        (
            "spaced merge key",
            format!("{routing}    <<  : *skippable\n"),
        ),
        (
            "tabbed merge key",
            format!("{routing}    <<\t: *skippable\n"),
        ),
        (
            "flow sequence alias",
            format!("{routing}    needs: [*other]\n"),
        ),
        (
            "later flow sequence alias",
            format!("{routing}    needs: [changes, *other]\n"),
        ),
        (
            "tab after the colon",
            format!("{routing}    continue-on-error:\t*yes\n"),
        ),
        (
            "tagged alias",
            format!("{routing}    continue-on-error: !!bool *yes\n"),
        ),
        (
            "tagged anchor",
            format!("{routing}    strategy: !!map &m {{}}\n"),
        ),
        (
            "tagged flow merge",
            format!("{routing}    env: !!map {{ <<: *skippable }}\n"),
        ),
    ] {
        let workflow = WORKFLOW.replacen(&routing, &replacement, 1);
        let problem = rejected(&workflow, case);
        assert!(
            problem.contains("anchors, aliases or merge keys"),
            "{case}: {problem}"
        );
    }
    // In the steps too: an aliased step or a merged step body.
    let step = format!("{STEP_NAME}\n{STEP_RUN}\n");
    for (case, extra) in [
        ("aliased step", "      - *conditional\n"),
        (
            "anchored step",
            "      - &later\n        name: x\n        run: true\n",
        ),
        (
            "merged step body",
            "      - name: x\n        <<: *conditional\n        run: true\n",
        ),
    ] {
        let workflow = WORKFLOW.replacen(&step, &format!("{step}{extra}"), 1);
        let problem = rejected(&workflow, case);
        assert!(
            problem.contains("anchors, aliases or merge keys"),
            "{case}: {problem}"
        );
    }
    // Shell text that only looks like YAML syntax is not refused.
    for text in [
        "echo a && echo b",
        "ls *.rs",
        "cat <<EOF",
        "echo \"key: *glob\"",
        "echo [*.rs] {a,*b}",
        "grep -qx x <<<\"$features\"",
        "echo '!important' *.log",
    ] {
        assert!(!yaml_indirection(&format!("        run: {text}")), "{text}");
    }
    assert!(!yaml_indirection("      # <<: *commented out"));
}
