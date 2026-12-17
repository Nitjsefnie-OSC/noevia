"""#4175: llama-server services disable /slots, keep POST /props off, and publish no host ports.

`/slots` is unused by Noevia production services; disabling it via `--no-slots` on the router
propagates to every child model process so per-slot task metadata (and debug prompt/generated text
if `LLAMA_SERVER_SLOTS_DEBUG` were ever enabled) cannot be queried. `GET /props` returns only
static model metadata and stays read-only (`--props` is never passed). Every llama-server service
stays on internal Docker networks with zero published host ports.
"""
import json
import os
import pathlib
import re
import shutil
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]

LLAMA_SERVICES = [
    ("compose.llamacpp.yaml", "llama"),
    ("deploy/examples/unraid-llamacpp.override.yml", "llama"),
    ("deploy/examples/unraid-llamacpp.override.yml", "embed"),
    ("compose.embed.yaml", "embed"),
    ("compose.embed.yaml", "embed-next"),
]

FORBIDDEN_ENV_KEYS = (
    "LLAMA_SERVER_SLOTS_DEBUG",
    "LLAMA_ARG_ENDPOINT_SLOTS",
    "LLAMA_ARG_ENDPOINT_PROPS",
)

STUBS = {
    "LLAMACPP_RENDER_DEVICE": "/dev/dri/renderD128",
    "LLAMACPP_CARD_DEVICE": "/dev/dri/card0",
    "LLAMACPP_MODELS_DIR": "/stub/models",
    "LLAMACPP_CONFIG_DIR": "/stub/config",
    "LLAMACPP_CACHE_DIR": "/stub/cache",
    "LLAMACPP_CHAT_MODEL": "stub-chat",
    "LLAMACPP_AUX_MODEL": "stub-aux",
    "LLAMACPP_EMBED_MODEL": "stub-embed",
    "MODEL_LOADER_TOKEN": "stub-not-a-secret",
    "MODEL_LOADER_DATA_DIR": "/stub/loader",
    "EMBED_MODEL_FILE": "stub-embed.gguf",
}


def service_block(text: str, service: str) -> str:
    """Lines of one two-space-indented service up to the next service or top-level key."""
    lines = text.splitlines()
    start = lines.index(f"  {service}:")
    body = []
    for line in lines[start + 1 :]:
        if re.match(r"^ {0,2}\S", line):
            break
        body.append(line)
    return "\n".join(body)


def command_args(block: str) -> list[str]:
    inline = re.search(r"^    command: \[(.*)\]$", block, re.M)
    if inline:
        return re.findall(r"\"([^\"]*)\"", inline.group(1))
    listed = re.search(r"^    command:\n((?:      - .*\n|      #.*\n)+)", block, re.M)
    if not listed:
        raise AssertionError("no command found in service block")
    return re.findall(r"^      - \"([^\"]*)\"", listed.group(1), re.M)


def environment_keys(block: str) -> set[str]:
    keys: set[str] = set()
    inside = False
    for line in block.splitlines():
        if re.match(r"^    environment:\s*$", line):
            inside = True
            continue
        if inside and re.match(r"^    \S", line):
            break
        m = re.match(r"^      ([A-Z_][A-Z0-9_]*):", line)
        if inside and m:
            keys.add(m.group(1))
    return keys


def hardening_problems(text: str, service: str) -> list[str]:
    block = service_block(text, service)
    args = command_args(block)
    env = environment_keys(block)
    problems: list[str] = []
    if "--no-slots" not in args:
        problems.append(f"{service}: missing --no-slots")
    if "--slots" in args:
        problems.append(f"{service}: explicitly enables --slots")
    if "--props" in args:
        problems.append(f"{service}: enables mutable POST /props via --props")
    for key in FORBIDDEN_ENV_KEYS:
        if key in env:
            problems.append(f"{service}: sets forbidden env {key}")
    if re.search(r"(?m)^    ports:", block):
        problems.append(f"{service}: publishes host ports")
    return problems


class LlamaSlotsHardeningTests(unittest.TestCase):
    def test_every_llama_server_service_disables_slots_and_publishes_no_ports(self):
        for rel, service in LLAMA_SERVICES:
            with self.subTest(file=rel, service=service):
                text = (ROOT / rel).read_text(encoding="utf-8")
                self.assertEqual(hardening_problems(text, service), [])

    def test_validator_catches_missing_no_slots_and_regressions(self):
        base = (ROOT / "compose.llamacpp.yaml").read_text(encoding="utf-8")
        no_flag = base.replace(", \"--no-slots\"", "", 1)
        self.assertIn("llama: missing --no-slots", hardening_problems(no_flag, "llama"))

        with_slots = base.replace("\"--no-slots\"", "\"--slots\"", 1)
        self.assertIn("llama: explicitly enables --slots", hardening_problems(with_slots, "llama"))

        with_props = base.replace("\"--no-slots\"", "\"--no-slots\", \"--props\"", 1)
        self.assertIn(
            "llama: enables mutable POST /props via --props",
            hardening_problems(with_props, "llama"),
        )

        with_debug = base.replace(
            "      LLAMA_CACHE: /cache\n",
            "      LLAMA_CACHE: /cache\n      LLAMA_SERVER_SLOTS_DEBUG: \"1\"\n",
            1,
        )
        self.assertIn(
            "llama: sets forbidden env LLAMA_SERVER_SLOTS_DEBUG",
            hardening_problems(with_debug, "llama"),
        )

        with_ports = base.replace(
            "    networks: [models]\n",
            "    ports:\n      - \"8080:8080\"\n    networks: [models]\n",
            1,
        )
        self.assertIn("llama: publishes host ports", hardening_problems(with_ports, "llama"))


@unittest.skipUnless(
    shutil.which("docker")
    and subprocess.run(["docker", "compose", "version"], capture_output=True).returncode == 0,
    "docker compose not installed",
)
class RenderedLlamaHardeningTests(unittest.TestCase):
    def test_rendered_stack_passes_no_slots_and_publishes_no_llama_ports(self):
        cmd = [
            "docker",
            "compose",
            "--env-file",
            ".env.example",
            "-f",
            "compose.yaml",
            "-f",
            "compose.llamacpp.yaml",
            "-f",
            "compose.embed.yaml",
            "config",
            "--format",
            "json",
        ]
        run_env = dict(os.environ, **STUBS)
        result = subprocess.run(cmd, cwd=ROOT, env=run_env, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 0, result.stderr)
        services = json.loads(result.stdout)["services"]
        for name in ("llama", "embed"):
            svc = services[name]
            self.assertIn("--no-slots", svc["command"], name)
            self.assertNotIn("--slots", svc["command"], name)
            self.assertNotIn("--props", svc["command"], name)
            self.assertIsNone(svc.get("ports"), name)


if __name__ == "__main__":
    unittest.main()
