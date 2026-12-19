"""#4317: code-worktree-helper overlay + web-supervisor.sh unprivileged Code-mode gate."""
import os
import pathlib
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
SUPERVISOR = ROOT / "build/web-supervisor.sh"
OVERLAY = ROOT / "deploy/examples/code-worktree-helper.override.yml"
DOCKERFILE = ROOT / "docker/Dockerfile.code-worktree-helper"


def profile_gate(root: int, env: dict[str, str]) -> subprocess.CompletedProcess[str]:
    clean_env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith(("NOEVIA_FEATURE_CODE_HARNESS", "CODE_HARNESS_", "NOEVIA_CODE_WORKTREE_HELPER_"))
    }
    clean_env.update(env)
    return subprocess.run(
        ["bash", "-c", 'source "$1"; profile_gate "$2"', "x", str(SUPERVISOR), str(root)],
        env=clean_env,
        capture_output=True,
        text=True,
        timeout=30,
    )


class OverlayAndSupervisorTests(unittest.TestCase):
    def test_overlay_and_dockerfile_exist_and_harden_helper(self):
        self.assertTrue(OVERLAY.is_file())
        self.assertTrue(DOCKERFILE.is_file())
        df_text = DOCKERFILE.read_text()
        self.assertIn("rust:1.99-slim-bookworm@sha256:", df_text)
        self.assertIn("debian:bookworm-slim@sha256:", df_text)
        self.assertIn("WORKTREE_HELPER_ROOT=/workspaces/trees", df_text)
        self.assertIn("WORKTREE_HELPER_PEER_UID=", df_text)
        text = OVERLAY.read_text()
        self.assertIn("network_mode: none", text)
        self.assertIn("read_only: true", text)
        self.assertIn("no-new-privileges:true", text)
        self.assertIn("CHOWN", text)
        self.assertIn("DAC_OVERRIDE", text)
        self.assertIn("FOWNER", text)
        self.assertIn("VERIFY_SOCKET_GID", text)
        self.assertIn("VERIFY_PEER_UID", text)
        self.assertIn("nocopy: true", text)
        self.assertIn("code-worktree-helper-socket:/run/code-worktree-helper:ro", text)
        self.assertIn("code-verify-socket:/run/noevia-verify:ro", text)
        self.assertIn("WEB_HARDENING_MODE: unprivileged", text)
        self.assertIn("create_host_path: false", text)
        # Ensure helper never mounts forbidden sources
        code_lines = "\n".join(
            line for line in text.splitlines() if not line.lstrip().startswith("#")
        )
        for forbidden in ("/var/run/docker.sock", "state/diary", "noevia-diary", "ui-data", "offsite"):
            self.assertNotIn(forbidden, code_lines)

    def test_profile_gate_unprivileged_code_mode_requires_helper(self):
        # Without helper: unprivileged + Code mode ON is refused
        res = profile_gate(0, {"NOEVIA_FEATURE_CODE_HARNESS": "true"})
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("code-worktree-helper", res.stderr)

        # Partial helper config (socket without token file): still refused
        res = profile_gate(
            0,
            {
                "NOEVIA_FEATURE_CODE_HARNESS": "true",
                "NOEVIA_CODE_WORKTREE_HELPER_SOCKET": "/run/code-worktree-helper/helper.sock",
            },
        )
        self.assertNotEqual(res.returncode, 0)

        # Path traversal in helper socket: refused
        res = profile_gate(
            0,
            {
                "NOEVIA_FEATURE_CODE_HARNESS": "true",
                "NOEVIA_CODE_WORKTREE_HELPER_SOCKET": "/run/../etc/helper.sock",
                "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE": "/run/code-worktree-helper-secrets/token",
            },
        )
        self.assertNotEqual(res.returncode, 0)

        # Valid helper socket + token file: allowed in unprivileged mode with Code mode ON
        res = profile_gate(
            0,
            {
                "NOEVIA_FEATURE_CODE_HARNESS": "true",
                "NOEVIA_CODE_WORKTREE_HELPER_SOCKET": "/run/code-worktree-helper/helper.sock",
                "NOEVIA_CODE_WORKTREE_HELPER_TOKEN_FILE": "/run/code-worktree-helper-secrets/token",
            },
        )
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("worktree_helper=configured", res.stderr)

        # Reduced-root mode still works unchanged without helper
        res = profile_gate(1, {"NOEVIA_FEATURE_CODE_HARNESS": "true"})
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertIn("run_as=reduced-root", res.stderr)


if __name__ == "__main__":
    unittest.main()
