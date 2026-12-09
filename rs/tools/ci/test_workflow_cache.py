"""Self-hosted jobs keep no cache steps: python3 -m unittest -v tools/ci/test_workflow_cache.py

sbstndalton/noevia#3033: every job runs on the self-hosted Buildhost runners, which still hold the platform's
default cache access. A cache step there (even one skipped by `if: runner.environment == 'github-hosted'`)
is either dead or lets a self-hosted job, which runs pull-request code, write a cache another job
restores. No job restores a GitHub cache any more, so a self-hosted job must not have a cache step at all.
"""
import pathlib
import re
import unittest
import yaml

REPO = pathlib.Path(__file__).resolve().parent.parent.parent
HOSTED_LABEL = re.compile(r"^(?:ubuntu|windows|macos)-[A-Za-z0-9._-]+$")


def is_github_hosted(runs_on):
    """Exempt only a single literal GitHub-hosted runner label (ubuntu-*, windows-*, macos-*).

    Lists, `labels:`/`group:` maps, expressions (`${{ ... }}`), and missing values are treated as
    self-hosted (not exempt).
    """
    if not isinstance(runs_on, str) or "${{" in runs_on:
        return False
    return bool(HOSTED_LABEL.fullmatch(runs_on.strip()))


def _action_name(uses):
    return uses.strip().lower().split("@", 1)[0].rstrip("/")


def _is_false_value(value):
    return value is False or (isinstance(value, str) and value.strip().lower() == "false")


def _is_nonempty(value):
    if value is None or value is False:
        return False
    if isinstance(value, str):
        return value.strip() != ""
    return True


def step_cache_reason(step):
    """Return a violation description if `step` uses or enables GitHub Actions cache, else None."""
    if not isinstance(step, dict):
        return "step is not a mapping"
    uses = step.get("uses")
    if not isinstance(uses, str):
        return None
    action = _action_name(uses)
    if action == "swatinem/rust-cache" or action.startswith("swatinem/rust-cache/"):
        return f"uses {uses.strip()}"
    if action == "actions/cache" or action.startswith("actions/cache/"):
        return f"uses {uses.strip()}"

    with_raw = step.get("with")
    with_map = (
        {str(k).strip().lower(): v for k, v in with_raw.items()}
        if isinstance(with_raw, dict)
        else {}
    )
    if action == "actions/setup-go" or action.startswith("actions/setup-go/"):
        if with_raw is not None and not isinstance(with_raw, dict):
            return f"uses {uses.strip()} with non-mapping `with:`"
        has_dep = _is_nonempty(with_map.get("cache-dependency-path"))
        if not _is_false_value(with_map.get("cache")) or has_dep:
            return f"uses {uses.strip()} without `cache: false`"
        return None

    if action.startswith("actions/setup-"):
        cache_val = with_map.get("cache")
        if _is_nonempty(cache_val) and not _is_false_value(cache_val):
            return f"uses {uses.strip()} with `cache:`"
        if _is_nonempty(with_map.get("cache-dependency-path")):
            return f"uses {uses.strip()} with `cache-dependency-path:`"
    return None


def _check_steps(steps, context):
    if steps is None:
        return []
    if not isinstance(steps, list):
        return [f"{context}: steps is not a list"]
    violations = []
    for idx, step in enumerate(steps, 1):
        reason = step_cache_reason(step)
        if reason:
            violations.append(f"{context} step {idx}: {reason}")
    return violations


def check_workflow(text, label="workflow.yml"):
    """Parse a workflow YAML document and return cache/structure violations for every non-exempt job."""
    data = yaml.safe_load(text)
    if not isinstance(data, dict):
        return [f"{label}: workflow did not parse to a mapping"]
    jobs = data.get("jobs")
    if not isinstance(jobs, dict) or len(jobs) == 0:
        return [f"{label}: workflow has 0 jobs"]
    violations = []
    for job_name, job in jobs.items():
        if not isinstance(job, dict):
            violations.append(f"{label} job {job_name}: job is not a mapping")
            continue
        if is_github_hosted(job.get("runs-on")):
            continue
        violations.extend(_check_steps(job.get("steps"), f"{label} job {job_name}"))
    return violations


def check_action(text, label="action.yml"):
    """Parse a composite/action YAML document and return cache violations."""
    data = yaml.safe_load(text)
    if not isinstance(data, dict):
        return [f"{label}: action did not parse to a mapping"]
    runs = data.get("runs")
    if not isinstance(runs, dict):
        return [f"{label}: missing `runs` mapping"]
    return _check_steps(runs.get("steps"), label)


class SelfHostedJobsHaveNoCache(unittest.TestCase):
    def test_no_self_hosted_job_has_a_cache_step(self):
        workflows = sorted((REPO / ".github" / "workflows").glob("*.y*ml"))
        self.assertTrue(any(w.name == "ci.yml" for w in workflows), "the workflows are read")
        for workflow in workflows:
            self.assertEqual(check_workflow(workflow.read_text(), workflow.name), [], workflow.name)

    def test_no_composite_action_has_a_cache_step(self):
        actions = sorted((REPO / ".github" / "actions").rglob("action.y*ml"))
        self.assertTrue(actions, "the composite actions are read")
        for action in actions:
            rel = action.relative_to(REPO).as_posix()
            self.assertEqual(check_action(action.read_text(), rel), [], rel)

    def test_rejects_bypass_forms(self):
        cases = {
            "block-list runs-on (self-hosted)": (
                "on: push\njobs:\n  a:\n    runs-on:\n      - self-hosted\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "block-list runs-on (ubuntu-latest list)": (
                "on: push\njobs:\n  a:\n    runs-on:\n      - ubuntu-latest\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "labels map (block)": (
                "on: push\njobs:\n  a:\n    runs-on:\n      labels: [self-hosted]\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "labels map (flow)": (
                "on: push\njobs:\n  a:\n    runs-on: {labels: [ubuntu-latest]}\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "vars expression": (
                "on: push\njobs:\n  a:\n    runs-on: ${{ vars.RUNNER }}\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "matrix expression": (
                "on: push\njobs:\n  a:\n    runs-on: ${{ matrix.os }}\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "partial matrix expression": (
                "on: push\njobs:\n  a:\n    runs-on: ubuntu-${{ matrix.ver }}\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "jobs: # comment": (
                "on: push\njobs: # comment\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "4-space indent": (
                "on: push\njobs:\n    a:\n        runs-on: self-hosted\n"
                "        steps:\n            - uses: actions/cache@v4\n"
            ),
            "quoted job key (double)": (
                "on: push\njobs:\n  \"a\":\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "quoted job key (single)": (
                "on: push\njobs:\n  'a':\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/cache@v4\n"
            ),
            "lowercase rust-cache": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: swatinem/rust-cache@v2\n"
            ),
            "mixed-case actions/cache/restore": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: Actions/Cache/Restore@v4\n"
            ),
            "quoted uses (double)": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: \"actions/cache@v4\"\n"
            ),
            "quoted uses (single)": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: 'Swatinem/rust-cache@v2'\n"
            ),
            "flow-map step": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - {uses: actions/cache@v4}\n"
            ),
            "flow-map step quoted": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - { uses: \"swatinem/rust-cache@v2\" }\n"
            ),
            "setup-node with cache": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-node@v4\n        with:\n          cache: npm\n"
            ),
            "setup-node with cache-dependency-path": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-node@v4\n        with:\n          cache-dependency-path: package-lock.json\n"
            ),
            "setup-python with cache": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-python@v5\n        with:\n          cache: pip\n"
            ),
            "setup-python with cache-dependency-path": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-python@v5\n        with:\n          cache-dependency-path: requirements.txt\n"
            ),
            "setup-java with cache": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-java@v4\n        with:\n          cache: gradle\n"
            ),
            "setup-go default (no with)": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-go@v5\n"
            ),
            "setup-go default (go-version only)": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-go@v5\n        with:\n          go-version: '1.22'\n"
            ),
            "setup-go cache true": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/setup-go@v5\n        with:\n          cache: true\n"
            ),
            "actions/cache/save": (
                "on: push\njobs:\n  a:\n    runs-on: self-hosted\n"
                "    steps:\n      - uses: actions/cache/save@v4\n"
            ),
            "skipped by runner.environment": (
                "on: push\njobs:\n  a:\n    runs-on: [\"self-hosted\"]\n"
                "    steps:\n      - if: runner.environment == 'github-hosted'\n        uses: Swatinem/rust-cache@abc\n"
            ),
        }
        for label, text in cases.items():
            with self.subTest(case=label):
                self.assertTrue(check_workflow(text, label), f"expected rejection for {label}")

    def test_rejects_zero_job_workflows(self):
        for label, text in (
            ("empty jobs map", "on: push\njobs: {}\n"),
            ("null jobs", "on: push\njobs:\n"),
            ("missing jobs", "on: push\n"),
        ):
            with self.subTest(case=label):
                self.assertTrue(check_workflow(text, label), f"expected 0-job failure for {label}")

    def test_allows_literal_github_hosted_and_cache_disabled_steps(self):
        text = (
            "on: push\njobs:\n"
            "  hosted_linux:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/cache@v4\n"
            "  hosted_win:\n    runs-on: windows-2022\n    steps:\n      - uses: Swatinem/rust-cache@v2\n"
            "  hosted_mac:\n    runs-on: macos-14\n    steps:\n      - uses: actions/setup-go@v5\n"
            "  reusable:\n    uses: ./.github/workflows/changed-areas.yml\n"
            "  self_hosted:\n    runs-on: [self-hosted, Linux, X64, buildhost]\n    steps:\n"
            "      - uses: actions/checkout@v4\n"
            "      - uses: actions/setup-node@v4\n        with:\n          node-version: 22\n"
            "      - uses: actions/setup-python@v5\n        with:\n          python-version: '3.12'\n"
            "      - uses: actions/setup-go@v5\n        with:\n          go-version: '1.22'\n          cache: false\n"
            "      - uses: actions/setup-go@v5\n        with:\n          cache: 'false'\n"
        )
        self.assertEqual(check_workflow(text), [])

    def test_composite_action_rejects_cache_steps(self):
        bad = (
            "name: Bad\nruns:\n  using: composite\n  steps:\n"
            "    - uses: swatinem/rust-cache@v2\n"
            "    - uses: actions/setup-node@v4\n      with:\n        cache: npm\n"
            "    - uses: actions/setup-go@v5\n"
        )
        self.assertEqual(len(check_action(bad)), 3)
        good = "name: Good\nruns:\n  using: composite\n  steps:\n    - uses: actions/checkout@v4\n"
        self.assertEqual(check_action(good), [])


if __name__ == "__main__":
    unittest.main()
