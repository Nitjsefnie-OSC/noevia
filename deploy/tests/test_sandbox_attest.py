"""attest.py must pass the walls of compose.yaml and refuse every single weakening."""
import argparse
import contextlib
import copy
import importlib.util
import io
import pathlib
import unittest
from unittest import mock

PATH = pathlib.Path(__file__).resolve().parents[1] / "sandbox-autonomy" / "attest.py"
SPEC = importlib.util.spec_from_file_location("sandbox_attest", PATH)
attest = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(attest)

TOOLS = "/srv/sandbox/tools"
IMAGE = "registry.example/base@sha256:" + "a" * 64
DIGEST = "b" * 64
REPO_DIGESTS = ["registry.example/base@sha256:" + "a" * 64]
IMAGE_ENV = ["PATH=/usr/bin:/bin", "PYTHON_VERSION=3.13.0", "NODE_OPTIONS=--x"]
URL = "http://model-proxy-inner:8790"
HARDENED = {
    "Privileged": False, "CapDrop": ["ALL"], "CapAdd": None, "ReadonlyRootfs": True,
    "SecurityOpt": ["no-new-privileges:true"], "PidsLimit": 512, "Memory": 1 << 32,
    "NanoCpus": 4_000_000_000, "PidMode": "", "IpcMode": "private", "UTSMode": "",
    "UsernsMode": "", "CgroupnsMode": "private", "Runtime": "runc", "Devices": None,
    "PortBindings": {}, "NetworkMode": "p_inner",
}
GOOD = {
    "Id": "me",
    "Name": "/p-sandbox-1",
    "Image": "sha256:synthetic",
    "Config": {"User": "10000:10000", "Image": IMAGE, "Env": [
        "HOME=/tmp", f"OPENAI_BASE_URL={URL}/v1", "OPENAI_API_KEY=none", f"HTTP_PROXY={URL}",
        f"HTTPS_PROXY={URL}", "NO_PROXY=model-proxy-inner", "PATH=/usr/bin:/bin", "PYTHON_VERSION=3.13.0",
    ]},
    "HostConfig": HARDENED,
    "Mounts": [{"Type": "bind", "Source": TOOLS, "Destination": "/tools"}],
    "NetworkSettings": {"Networks": {"p_inner": {}}},
}
NETWORK = {
    "Internal": True, "EnableIPv6": False,
    "Options": {"com.docker.network.bridge.inhibit_ipv4": "true"},
    "Containers": {"me": {"Name": "p-sandbox-1"}, "peer": {"Name": "p-model-proxy-1"}},
}
OUTER = {"Containers": {"peer": {"Name": "p-model-proxy-1"}}}
PROXY = {
    "Id": "peer",
    "Config": {
        "User": "65532:65532", "Image": IMAGE, "Entrypoint": [attest.PROXY_BINARY], "Cmd": None,
        "Env": [
            "SMP_LISTEN=model-proxy-inner:8790", "SMP_GATEWAY=gateway:8000", "SMP_GATE=gate:11445",
            "SMP_GATEWAY_TOKEN_FILE=/run/smp/gateway-token", "SMP_GATE_TOKEN_FILE=/run/smp/gate-token",
            "PATH=/usr/bin:/bin",
        ],
    },
    "HostConfig": dict(HARDENED, IpcMode="private", NetworkMode="p_inner"),
    "Mounts": [
        {"Type": "bind", "Source": "/srv/x", "Destination": target, "RW": False}
        for target in sorted(attest.PROXY_MOUNTS)
    ],
    "NetworkSettings": {"Networks": {"p_inner": {}, "p_outer": {}}},
}


def with_image(value, image):
    value = copy.deepcopy(value)
    value["Config"]["Image"] = image
    return value


def mount(source, target):
    return lambda c, n: c["Mounts"].append({"Type": "bind", "Source": source, "Destination": target})


def host(key, value):
    return lambda c, n: c["HostConfig"].__setitem__(key, value)


def env(entry):
    return lambda c, n: c["Config"]["Env"].append(entry)


def alias(name):
    return lambda c, n: c["NetworkSettings"]["Networks"]["p_inner"].__setitem__("Aliases", [name])


WEAKENINGS = {
    "root": lambda c, n: c["Config"].__setitem__("User", "0:0"),
    "named user": lambda c, n: c["Config"].__setitem__("User", "root"),
    "no user": lambda c, n: c["Config"].__setitem__("User", ""),
    "privileged": host("Privileged", True),
    "caps kept": host("CapDrop", []),
    "cap added": host("CapAdd", ["SYS_ADMIN"]),
    "writable root": host("ReadonlyRootfs", False),
    "new privileges": host("SecurityOpt", []),
    "no-new-privileges false": host("SecurityOpt", ["no-new-privileges:false"]),
    "seccomp off": host("SecurityOpt", ["no-new-privileges:true", "seccomp=unconfined"]),
    "seccomp replaced": host("SecurityOpt", ["no-new-privileges:true", 'seccomp={"defaultAction":"SCMP_ACT_ALLOW"}']),
    "selinux off": host("SecurityOpt", ["no-new-privileges:true", "label=disable"]),
    "host cgroupns": host("CgroupnsMode", "host"),
    "other runtime": host("Runtime", "nvidia"),
    "no pids limit": host("PidsLimit", None),
    "no memory limit": host("Memory", 0),
    "no cpu limit": host("NanoCpus", 0),
    "host pid": host("PidMode", "host"),
    "host ipc": host("IpcMode", "host"),
    "a device": host("Devices", [{"PathOnHost": "/dev/dri"}]),
    "a published port": host("PortBindings", {"80/tcp": [{}]}),
    "host network": host("NetworkMode", "host"),
    "an extra host": host("ExtraHosts", ["gateway:203.0.113.9"]),
    "another resolver": host("Dns", ["203.0.113.9"]),
    "a search domain": host("DnsSearch", ["example"]),
    "resolver options": host("DnsOptions", ["ndots:9"]),
    "a link": host("Links", ["/x:/p-sandbox-1/gateway"]),
    "a network link": lambda c, n: c["NetworkSettings"]["Networks"]["p_inner"].__setitem__("Links", ["x:gate"]),
    "the gateway's name": alias("Gateway."),
    "the gate's name": alias("gate"),
    "named as the gate": lambda c, n: c.__setitem__("Name", "/gate"),
    "docker socket": mount("/var/run/docker.sock", "/var/run/docker.sock"),
    "diary mount": mount("/var/lib/noevia-diary", "/diary"),
    "secrets mount": mount("/srv/secrets", "/run/secrets"),
    "database mount": mount("/srv/appdata/cowork.db", "/data/cowork.db"),
    "host root": mount("/", "/host"),
    "another tools folder": lambda c, n: c["Mounts"][0].__setitem__("Source", "/"),
    "no mounts field": lambda c, n: c.__setitem__("Mounts", None),
    "a token in env": env("NOEVIA_SERVICE_TOKEN=synthetic"),
    "a real api key": env("OPENAI_API_KEY=synthetic"),
    "a database url": env("DATABASE_URL=postgres://u:synthetic@db/x"),
    "a personal token": env("GH_PAT=synthetic"),
    "a dsn": env("SENTRY_DSN=synthetic"),
    "an auth value": env("NOEVIA_AUTH=synthetic"),
    "a changed image variable": env("PATH=/tools:/usr/bin"),
    "an unlisted image variable": env("NODE_OPTIONS=--x"),
    "another proxy address": env("HTTP_PROXY=http://elsewhere:1"),
    "a second network": lambda c, n: c["NetworkSettings"]["Networks"].__setitem__("bridge", {}),
    "network not internal": lambda c, n: n.__setitem__("Internal", False),
    "ipv6": lambda c, n: n.__setitem__("EnableIPv6", True),
    "host on the bridge": lambda c, n: n.__setitem__("Options", {}),
    "extra peer": lambda c, n: n["Containers"].__setitem__("x", {"Name": "cowork-web-1"}),
    "peers unreadable": lambda c, n: n.pop("Containers"),
}


def config(key, value):
    return lambda p: p["Config"].__setitem__(key, value)


PROXY_WEAKENINGS = {
    "root": config("User", "0"),
    "another image": config("Image", "registry.example/other@sha256:" + "c" * 64),
    "another program": config("Entrypoint", ["/bin/sh"]),
    "extra arguments": config("Cmd", ["-c", "x"]),
    "extra mount": lambda p: p["Mounts"].append({"Type": "bind", "Source": "/", "Destination": "/host", "RW": False}),
    "writable program": lambda p: p["Mounts"][0].__setitem__("RW", True),
    "a missing mount": lambda p: p["Mounts"].pop(),
    "a preload": lambda p: p["Config"]["Env"].append("LD_PRELOAD=/x.so"),
    "a third network": lambda p: p["NetworkSettings"]["Networks"].__setitem__("bridge", {}),
    "privileged": lambda p: p["HostConfig"].__setitem__("Privileged", True),
    "writable root": lambda p: p["HostConfig"].__setitem__("ReadonlyRootfs", False),
    "an extra host": lambda p: p["HostConfig"].__setitem__("ExtraHosts", ["gateway:203.0.113.9"]),
    "another resolver": lambda p: p["HostConfig"].__setitem__("Dns", ["203.0.113.9"]),
    "a search domain": lambda p: p["HostConfig"].__setitem__("DnsSearch", ["example"]),
    "resolver options": lambda p: p["HostConfig"].__setitem__("DnsOptions", ["ndots:9"]),
    "a link": lambda p: p["HostConfig"].__setitem__("Links", ["/x:/p-model-proxy-1/gateway"]),
    "another way out": lambda p: p["NetworkSettings"].__setitem__("Networks", {"p_inner": {}, "bridge": {}}),
    "another gateway": lambda p: p["Config"]["Env"].__setitem__(1, "SMP_GATEWAY=stub:8000"),
    "a second gateway": lambda p: p["Config"]["Env"].append("SMP_GATEWAY=stub:8000"),
    "no gateway": lambda p: p["Config"]["Env"].pop(1),
    "another gate": lambda p: p["Config"]["Env"].__setitem__(2, "SMP_GATE=stub:8000"),
    "a second gate": lambda p: p["Config"]["Env"].append("SMP_GATE=stub:8000"),
    "no gate": lambda p: p["Config"]["Env"].pop(2),
}


RUNNER = {
    "State": {"Running": True, "Restarting": False},
    "Config": {
        "Image": IMAGE,
        "User": "10000:10000", "Entrypoint": [attest.KEEPER_BINARY, "test-runner"], "Cmd": None,
        "Env": ["SK_JOBS=/jobs", "SK_RESULTS=/results", "SK_SCRATCH=/tmp", "PATH=/usr/bin:/bin"],
    },
    "HostConfig": dict(HARDENED, NetworkMode="none"),
    "Mounts": [
        {"Type": "bind", "Source": "/srv/keeper", "Destination": attest.KEEPER_BINARY, "RW": False},
        {"Type": "bind", "Source": "/srv/jobs", "Destination": "/jobs", "RW": False},
        {"Type": "bind", "Source": "/srv/results", "Destination": "/results", "RW": True},
    ],
    "NetworkSettings": {"Networks": {"none": {}}},
}

RUNNER_WEAKENINGS = {
    "not running": lambda r: r["State"].__setitem__("Running", False),
    "crash looping": lambda r: r["State"].__setitem__("Restarting", True),
    "no state": lambda r: r.pop("State"),
    "root": config("User", "0"),
    "a shell": config("Entrypoint", ["/bin/sh"]),
    "extra arguments": config("Cmd", ["x"]),
    "behind an init": lambda r: r["HostConfig"].__setitem__("Init", True),
    "a bridge": lambda r: r["HostConfig"].__setitem__("NetworkMode", "bridge"),
    "attached network": lambda r: r["NetworkSettings"]["Networks"].__setitem__("x", {}),
    "writable jobs": lambda r: r["Mounts"][1].__setitem__("RW", True),
    "other jobs": lambda r: r["Mounts"][1].__setitem__("Source", "/"),
    "the tools too": lambda r: r["Mounts"].append(
        {"Type": "bind", "Source": TOOLS, "Destination": "/tools", "RW": False}),
    "no results": lambda r: r["Mounts"].pop(),
    "a token": lambda r: r["Config"]["Env"].append("SK_TOKEN_FILE=/x"),
    "privileged": lambda r: r["HostConfig"].__setitem__("Privileged", True),
}


def runner(value, mounted=DIGEST, image=IMAGE, digests=REPO_DIGESTS):
    return attest.check_runner(value, "/srv/jobs", "/srv/results", DIGEST, mounted, image, digests, IMAGE_ENV)


def sandbox(container, network, image=IMAGE, digests=REPO_DIGESTS):
    return attest.check(
        container, {"p_inner": network}, TOOLS, image, digests, IMAGE_ENV,
        upstream=("gateway:8000", "gate:11445"),
    )


def peer(proxy, image=IMAGE, digest=DIGEST, mounted=DIGEST, digests=REPO_DIGESTS):
    return attest.check_proxy(
        proxy, "p_inner", "p_outer", image, digest, mounted, "gateway:8000", "gate:11445", digests, IMAGE_ENV
    )


class AttestTest(unittest.TestCase):
    def test_the_compose_walls_pass(self):
        self.assertEqual(sandbox(copy.deepcopy(GOOD), copy.deepcopy(NETWORK)), [])
        self.assertEqual(peer(copy.deepcopy(PROXY)), [])

    def test_every_weakening_is_refused(self):
        for name, weaken in WEAKENINGS.items():
            with self.subTest(name):
                container, network = copy.deepcopy(GOOD), copy.deepcopy(NETWORK)
                weaken(container, network)
                self.assertTrue(sandbox(container, network), name)

    def test_every_weakening_of_the_proxy_is_refused(self):
        for name, weaken in PROXY_WEAKENINGS.items():
            with self.subTest(name):
                proxy = copy.deepcopy(PROXY)
                weaken(proxy)
                self.assertTrue(peer(proxy), name)
        self.assertTrue(peer(copy.deepcopy(PROXY), mounted="d" * 64), "another binary")
        self.assertTrue(peer(copy.deepcopy(PROXY), mounted=None), "unreadable binary")
        self.assertTrue(peer(copy.deepcopy(PROXY), image="base:latest"), "unpinned")

    def test_the_runner_walls(self):
        self.assertEqual(runner(copy.deepcopy(RUNNER)), [])
        for name, weaken in RUNNER_WEAKENINGS.items():
            with self.subTest(name):
                value = copy.deepcopy(RUNNER)
                weaken(value)
                self.assertTrue(runner(value), name)
        self.assertTrue(runner(copy.deepcopy(RUNNER), mounted="d" * 64), "another binary")

    def test_the_images_are_pinned_by_a_digest_they_carry(self):
        other = "registry.example/base@sha256:" + "c" * 64
        short = "registry.example/base@sha256:abc"
        for name, check in (
            ("sandbox", lambda image, started, digests: sandbox(
                with_image(GOOD, started), copy.deepcopy(NETWORK), image, digests)),
            ("proxy", lambda image, started, digests: peer(with_image(PROXY, started), image, digests=digests)),
            ("runner", lambda image, started, digests: runner(
                with_image(RUNNER, started), image=image, digests=digests)),
        ):
            with self.subTest(name):
                self.assertEqual(check(IMAGE, IMAGE, REPO_DIGESTS), [])
                self.assertTrue(check(IMAGE, other, REPO_DIGESTS), "another reference")
                self.assertTrue(check(IMAGE, IMAGE, [other]), "the running image is another")
                self.assertTrue(check(IMAGE, IMAGE, []), "a local image has no digest")
                self.assertTrue(check("base:latest", "base:latest", REPO_DIGESTS), "a tag")
                self.assertTrue(check(short, short, [short]), "a short digest")

    def test_the_way_out_holds_only_the_named_containers(self):
        stand_in = {"Containers": dict(OUTER["Containers"], x={"Name": "stand-in"})}
        self.assertEqual(attest.check_outer(PROXY, OUTER, []), [])
        self.assertEqual(attest.check_outer(PROXY, stand_in, ["stand-in"]), [])
        self.assertTrue(attest.check_outer(PROXY, stand_in, []), "an unnamed container")
        self.assertTrue(attest.check_outer(PROXY, OUTER, ["gateway"]), "a named one is gone")
        self.assertTrue(attest.check_outer(PROXY, {}, []), "unreadable")

    def test_the_proxy_is_asked_about_its_token_and_its_gate(self):
        args = argparse.Namespace(
            container="c", tools_dir=TOOLS, gateway="gateway:8000", gate="gate:11445",
            proxy_image=IMAGE, proxy_sha256=DIGEST, sandbox_image=IMAGE, allow_env=[],
            outer_network="p_outer", outer_peer=[],
        )
        stand_in = {"Containers": dict(OUTER["Containers"], x={"Name": "stand-in"})}
        for failing, outer, findings in (
            (None, OUTER, []),
            ("check", OUTER, ["proxy: the gateway does not confirm an inference:local-only token"]),
            ("check-gate", OUTER, ["proxy: the gate does not answer as the inference gate"]),
            # A refused peer is not asked anything.
            ("unasked", stand_in, ["proxy: the containers on the outer network are not exactly the --outer-peer ones"]),
        ):
            found = {"c": GOOD, "peer": PROXY, "p_inner": NETWORK, "p_outer": outer}
            asked = []

            def docker(*command, check_output=True, failing=failing, asked=asked):
                asked.append(command[-1])
                return argparse.Namespace(returncode=int(command[-1] == failing))

            with self.subTest(failing), mock.patch.multiple(
                attest,
                docker=docker,
                inspect=lambda *command, found=found: copy.deepcopy(found[command[-1]]),
                image_facts=lambda container: (IMAGE_ENV, REPO_DIGESTS),
                sha256_of_mount=lambda container: DIGEST,
            ):
                self.assertEqual(attest.attest_sandbox(args), findings)
                self.assertEqual(asked, [] if failing == "unasked" else ["check", "check-gate"])

    def test_the_options_that_must_come_together(self):
        image = ["--sandbox-image", IMAGE]
        sandbox_args = [
            "--container", "c", "--tools-dir", TOOLS, "--proxy-image", IMAGE, "--proxy-sha256", DIGEST,
            "--gateway", "g:1", "--gate", "g:2", "--outer-network", "o",
        ]
        runner_args = ["--runner", "r", "--jobs-dir", "/j", "--results-dir", "/r", "--keeper-sha256", DIGEST]
        without = [sandbox_args[:at] + sandbox_args[at + 2:] + image for at in range(0, len(sandbox_args), 2)]
        bad_addresses = [
            sandbox_args + image + [option, value]
            for option in ("--gateway", "--gate")
            for value in ("g", "g:", ":1", "g:0", "g:65536", "g:1 ", "http://g:1", "a b:1", "[::1]:1", "g:1\nx")
        ]
        for argv in (
            *bad_addresses,
            *without,
            sandbox_args,
            runner_args,
            image,
            runner_args + image + ["--allow-env", "X"],
            runner_args + image + ["--outer-peer", "x"],
            [],
        ):
            with self.subTest(argv=argv), self.assertRaises(SystemExit) as stopped:
                with contextlib.redirect_stderr(io.StringIO()):
                    attest.main(argv)
            self.assertEqual(stopped.exception.code, 2)

    def test_a_refusal_never_prints_a_value(self):
        container = copy.deepcopy(GOOD)
        container["Config"]["Env"].append("DATABASE_URL=postgres://u:synthetic@db/x")
        self.assertNotIn("synthetic", " ".join(sandbox(container, copy.deepcopy(NETWORK))))

    def test_nothing_readable_is_refused(self):
        self.assertTrue(attest.check({}, {}, TOOLS, IMAGE))
        self.assertTrue(attest.check_proxy({}, "p_inner", "p_outer", IMAGE, DIGEST, None, "gateway:8000", "gate:1"))

    def test_gate_pubkey_is_pinned_when_configured(self):
        pk = "c" * 64
        other = "d" * 64
        pinned = copy.deepcopy(PROXY)
        pinned["Config"]["Env"].append(f"SMP_GATE_PUBKEY={pk}")
        self.assertEqual(
            attest.check_proxy(
                pinned, "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey=pk,
            ),
            [],
        )
        # Missing SMP_GATE_PUBKEY when --gate-pubkey is given is refused.
        self.assertTrue(
            attest.check_proxy(
                copy.deepcopy(PROXY), "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey=pk,
            )
        )
        # Wrong SMP_GATE_PUBKEY is refused.
        self.assertTrue(
            attest.check_proxy(
                pinned, "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey=other,
            )
        )
        # Unattested SMP_GATE_PUBKEY is refused when --gate-pubkey is not passed.
        self.assertTrue(peer(pinned))
        # Duplicate SMP_GATE_PUBKEY is refused.
        dup = copy.deepcopy(pinned)
        dup["Config"]["Env"].append(f"SMP_GATE_PUBKEY={pk}")
        self.assertTrue(
            attest.check_proxy(
                dup, "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey=pk,
            )
        )
        # Empty gate_pubkey or empty SMP_GATE_PUBKEY is rejected directly by check_proxy.
        empty_env = copy.deepcopy(PROXY)
        empty_env["Config"]["Env"].append("SMP_GATE_PUBKEY=")
        self.assertTrue(
            attest.check_proxy(
                empty_env, "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey="",
            )
        )
        self.assertTrue(
            attest.check_proxy(
                empty_env, "p_inner", "p_outer", IMAGE, DIGEST, DIGEST,
                "gateway:8000", "gate:11445", REPO_DIGESTS, IMAGE_ENV, gate_pubkey=pk,
            )
        )
        self.assertTrue(peer(empty_env))

        # Empty and invalid --gate-pubkey values are rejected by CLI parser.
        for bad in ("", "   ", "not-hex", "c" * 63, "C" * 64):
            argv = [
                "--container", "c", "--tools-dir", TOOLS, "--proxy-image", IMAGE, "--proxy-sha256", DIGEST,
                "--gateway", "g:1", "--gate", "g:2", "--outer-network", "o", "--sandbox-image", IMAGE,
                "--gate-pubkey", bad,
            ]
            with self.subTest(gate_pubkey=bad), self.assertRaises(SystemExit) as stopped:
                with contextlib.redirect_stderr(io.StringIO()):
                    attest.main(argv)
            self.assertEqual(stopped.exception.code, 2)

        # --gate-pubkey "" without --container also fails closed with exit 2.
        with self.assertRaises(SystemExit) as stopped, contextlib.redirect_stderr(io.StringIO()):
            attest.main([
                "--runner", "r", "--jobs-dir", "/j", "--results-dir", "/r",
                "--keeper-sha256", DIGEST, "--sandbox-image", IMAGE, "--gate-pubkey", "",
            ])
        self.assertEqual(stopped.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
