#!/usr/bin/env python3
"""Refuse automatic approval unless a running sandbox really has the walls of compose.yaml.

    attest.py --container NAME --tools-dir /abs/tools --gateway HOST:PORT --gate HOST:PORT \
              --proxy-image IMAGE@sha256:... --proxy-sha256 HEX \
              [--sandbox-image IMAGE@sha256:...] [--allow-env NAME ...]

    attest.py --runner NAME --jobs-dir DIR --results-dir DIR --keeper-sha256 HEX

The second form (it may be combined with the first) checks the self-test runner of
compose.keeper.yaml: no network, only its program, the jobs folder read-only and the results folder.

Reads `docker inspect` of the sandbox, its network, the one peer on that network and that peer's
networks, then asks the peer whether its token holds local inference and nothing else. Exit 0 and
`walls: ok`, or exit 1 and one line per missing wall. Anything it cannot read is a missing wall.

`--gateway` and `--gate` are the model gateway and inference gate the proxy must be set to; without
them a stand-in would pass. The proxy is also asked whether its gate behaves as the inference gate,
since a gate that never reports the owner would stop the sandbox from yielding. `--proxy-sha256` is the digest of the sandbox-model-proxy binary that
was reviewed and built. `--sandbox-image` also requires the sandbox to be that image, by digest.
`--allow-env` admits one more variable of the sandbox IMAGE (its value must be the image's own).
"""
import argparse
import hashlib
import json
import subprocess
import sys

PEER = "model-proxy-inner"
PROXY_BINARY = "/usr/local/bin/sandbox-model-proxy"
PROXY_MOUNTS = {PROXY_BINARY, "/run/smp/gateway-token", "/run/smp/gate-token"}
PROXY_URL = f"http://{PEER}:8790"
# Exactly what compose.yaml sets. Every other variable must be one of the image's own, below.
SANDBOX_ENV = {
    "HOME": "/tmp",
    "OPENAI_BASE_URL": f"{PROXY_URL}/v1",
    # Not a credential: clients insist on a value.
    "OPENAI_API_KEY": "none",
    "HTTP_PROXY": PROXY_URL,
    "HTTPS_PROXY": PROXY_URL,
    "NO_PROXY": PEER,
}
PROXY_ENV = {
    "SMP_LISTEN": f"{PEER}:8790",
    "SMP_GATEWAY": None,  # must equal --gateway, checked in check_proxy
    "SMP_GATE": None,  # must equal --gate, likewise
    "SMP_GATEWAY_TOKEN_FILE": "/run/smp/gateway-token",
    "SMP_GATE_TOKEN_FILE": "/run/smp/gate-token",
}
KEEPER_BINARY = "/usr/local/bin/sandbox-keeper"
RUNNER_ENV = {"SK_JOBS": "/jobs", "SK_RESULTS": "/results", "SK_SCRATCH": "/tmp"}
# Ordinary variables a base image carries. GPG_KEY is the public signing key id of the Python image.
IMAGE_ENV = {"PATH", "LANG", "LC_ALL", "PYTHON_VERSION", "PYTHON_SHA256", "PYTHON_PIP_VERSION", "GPG_KEY"}


def check_env(env, expected, image_env, allowed, who):
    """Names only in the output: a value may be the very secret that must not be there."""
    bad = []
    for entry in env or []:
        name, _, value = str(entry).partition("=")
        if name in expected and expected[name] in (None, value):
            continue
        if name not in expected and name in allowed and entry in image_env:
            continue
        bad.append(f"{who}environment variable {name} is not allowed")
    return bad


def check_hardening(container, who=""):
    """The walls every container here has: unprivileged, confined, limited, nothing shared."""
    bad = []
    host = container.get("HostConfig") or {}
    config = container.get("Config") or {}

    uid = str(config.get("User") or "").split(":")[0]
    if not uid.isdigit() or int(uid) == 0:
        bad.append("user: must be a non-zero numeric uid")
    if host.get("Privileged") is not False:
        bad.append("privileged")
    if "ALL" not in (host.get("CapDrop") or []):
        bad.append("capabilities: ALL not dropped")
    if host.get("CapAdd"):
        bad.append("capabilities: some were added back")
    if host.get("ReadonlyRootfs") is not True:
        bad.append("root filesystem is writable")
    options = [str(o) for o in host.get("SecurityOpt") or []]
    if not any(o.startswith("no-new-privileges") and not o.endswith("false") for o in options):
        bad.append("no-new-privileges is off")
    if any("unconfined" in o for o in options):
        bad.append("seccomp or apparmor is unconfined")
    if any(o.startswith(("seccomp=", "seccomp:")) for o in options):
        bad.append("a replaced seccomp profile")
    if any(o.replace(":", "=") == "label=disable" for o in options):
        bad.append("SELinux labelling is disabled")
    for key, label in (("PidsLimit", "pids"), ("Memory", "memory"), ("NanoCpus", "CPU")):
        if not isinstance(host.get(key), int) or host[key] <= 0:
            bad.append(f"no {label} limit")
    if host.get("PidMode") not in ("", None):
        bad.append("shares a PID namespace")
    if host.get("IpcMode") not in ("", "private"):
        bad.append("shares an IPC namespace")
    if host.get("UTSMode") not in ("", None):
        bad.append("shares the host name namespace")
    if host.get("CgroupnsMode") == "host":
        bad.append("shares the host cgroup namespace")
    if host.get("Runtime") not in ("", None, "runc"):
        bad.append("a non-default runtime")
    if host.get("UsernsMode") == "host" and uid == "0":
        bad.append("shares the user namespace")
    for key in ("Devices", "DeviceRequests", "DeviceCgroupRules", "VolumesFrom", "GroupAdd", "PortBindings"):
        if host.get(key):
            bad.append(f"{key} is not empty")
    if host.get("NetworkMode") in ("host", "bridge") or str(host.get("NetworkMode")).startswith("container:"):
        bad.append("uses a shared network mode")
    return [who + line for line in bad]


def binds(container, who=""):
    """`(bind mounts, findings)`; tmpfs is private to the container."""
    mounts = container.get("Mounts")
    if not isinstance(mounts, list):
        return [], [who + "mounts cannot be read"]
    return [m for m in mounts if m.get("Type") != "tmpfs"], []


def check(container, networks, tools_dir, image_env=(), allow_env=(), image=None):
    """The sandbox and each of its `networks` (name -> inspect), as docker returns them. `image`,
    when given, is the one the sandbox must run, pinned by digest."""
    bad = check_hardening(container)

    mounts, unread = binds(container)
    bad += unread
    seen_tools = False
    for mount in mounts:
        source, target = str(mount.get("Source")), str(mount.get("Destination"))
        if mount.get("Type") == "bind" and target == "/tools" and source == tools_dir:
            seen_tools = True
            continue
        bad.append(f"unexpected mount at {target}")
    if not seen_tools:
        bad.append("the tools folder is not the expected one")

    config = container.get("Config") or {}
    if image is not None and ("@sha256:" not in image or config.get("Image") != image):
        bad.append("not the expected sandbox image, pinned by digest")
    bad += check_env(config.get("Env"), SANDBOX_ENV, set(image_env), IMAGE_ENV | set(allow_env), "")

    attached = (container.get("NetworkSettings") or {}).get("Networks") or {}
    if len(attached) != 1:
        bad.append("must be on exactly one network")
    for name in attached:
        network = networks.get(name) or {}
        if network.get("Internal") is not True:
            bad.append(f"network {name} is not internal")
        if network.get("EnableIPv6") is not False:
            bad.append(f"network {name} has IPv6")
        if (network.get("Options") or {}).get("com.docker.network.bridge.inhibit_ipv4") != "true":
            bad.append(f"network {name} gives the host an address")
        if len(peers_of(container, network)) != 1:
            bad.append(f"network {name}: the only other peer must be the model proxy")
    return bad


def peers_of(container, network):
    """Ids of the other containers on `network`; empty when they cannot be read."""
    peers = network.get("Containers")
    if not isinstance(peers, dict):
        return []
    return [key for key in peers if key != container.get("Id")]


def check_proxy(proxy, inner, image, digest, mounted_digest, gateway, gate, image_env=()):
    """The one peer. `inner` is the sandbox's network name; `mounted_digest` the sha256 of the
    file mounted as its program (None when unreadable); `gateway` and `gate` the `host:port` of
    each that it must use."""
    bad = check_hardening(proxy, "proxy: ")
    config = proxy.get("Config") or {}
    if "@sha256:" not in image or config.get("Image") != image:
        bad.append("proxy: not the expected image, pinned by digest")
    if config.get("Entrypoint") != [PROXY_BINARY] or config.get("Cmd"):
        bad.append("proxy: does not run exactly the model proxy")
    mounts, unread = binds(proxy, "proxy: ")
    bad += unread
    for mount in mounts:
        target = mount.get("Destination")
        if mount.get("Type") != "bind" or target not in PROXY_MOUNTS or mount.get("RW") is not False:
            bad.append(f"proxy: unexpected or writable mount at {target}")
    if {m.get("Destination") for m in mounts} != PROXY_MOUNTS:
        bad.append("proxy: its program and two token files are not all mounted")
    if mounted_digest is None or mounted_digest != digest.lower():
        bad.append("proxy: the mounted program is not the reviewed build")
    bad += check_env(config.get("Env"), PROXY_ENV, set(image_env), IMAGE_ENV, "proxy: ")
    for name, wanted, label in (("SMP_GATEWAY", gateway, "gateway"), ("SMP_GATE", gate, "gate")):
        set_to = [e for e in config.get("Env") or [] if str(e).startswith(f"{name}=")]
        if set_to != [f"{name}={wanted}"]:
            bad.append(f"proxy: not the expected {label}")
    attached = (proxy.get("NetworkSettings") or {}).get("Networks") or {}
    if inner not in attached or len(attached) != 2:
        bad.append("proxy: must be on the sandbox's network and exactly one other")
    return bad


def check_runner(runner, jobs_dir, results_dir, digest, mounted_digest, image_env=()):
    """Where agent-written self-tests run. `mounted_digest` is the sha256 of the file mounted as
    its program (None when unreadable)."""
    bad = check_hardening(runner, "runner: ")
    state = runner.get("State") or {}
    if state.get("Running") is not True or state.get("Restarting") is not False:
        bad.append("runner: is not running")
    config = runner.get("Config") or {}
    if config.get("Entrypoint") != [KEEPER_BINARY, "test-runner"] or config.get("Cmd"):
        bad.append("runner: does not run exactly the test runner")
    if (runner.get("HostConfig") or {}).get("Init"):
        bad.append("runner: must be the first process, or a test could stop it")
    if (runner.get("HostConfig") or {}).get("NetworkMode") != "none":
        bad.append("runner: has a network")
    attached = (runner.get("NetworkSettings") or {}).get("Networks") or {}
    if set(attached) - {"none"}:
        bad.append("runner: is attached to a network")
    expected = {
        KEEPER_BINARY: (None, False),
        "/jobs": (jobs_dir, False),
        "/results": (results_dir, True),
    }
    mounts, unread = binds(runner, "runner: ")
    bad += unread
    seen = set()
    for mount in mounts:
        target = mount.get("Destination")
        source, writable = expected.get(target, (None, None))
        if (
            mount.get("Type") != "bind"
            or writable is None
            or mount.get("RW") is not writable
            or (source is not None and mount.get("Source") != source)
        ):
            bad.append(f"runner: unexpected mount at {target}")
        seen.add(target)
    if seen != set(expected):
        bad.append("runner: its program, jobs and results are not all mounted")
    if mounted_digest is None or mounted_digest != digest.lower():
        bad.append("runner: the mounted program is not the reviewed build")
    bad += check_env(config.get("Env"), RUNNER_ENV, set(image_env), IMAGE_ENV, "runner: ")
    return bad


def docker(*args, check_output=True):
    return subprocess.run(["docker", *args], check=check_output, capture_output=True, text=True, timeout=60)


def inspect(*args):
    return json.loads(docker(*args).stdout)[0]


def image_env(container):
    config = inspect("image", "inspect", container["Image"]).get("Config") or {}
    return config.get("Env") or []


def sha256_of_mount(container, program=PROXY_BINARY):
    for mount in container.get("Mounts") or []:
        if mount.get("Destination") == program:
            try:
                with open(mount["Source"], "rb") as handle:
                    return hashlib.sha256(handle.read()).hexdigest()
            except (OSError, KeyError):
                return None
    return None


def attest_runner(args):
    runner = inspect("container", "inspect", args.runner)
    return check_runner(
        runner,
        args.jobs_dir,
        args.results_dir,
        args.keeper_sha256,
        sha256_of_mount(runner, KEEPER_BINARY),
        image_env(runner),
    )


def attest_sandbox(args):
    container = inspect("container", "inspect", args.container)
    names = (container.get("NetworkSettings") or {}).get("Networks") or {}
    networks = {name: inspect("network", "inspect", name) for name in names}
    bad = check(
        container, networks, args.tools_dir, image_env(container), args.allow_env, args.sandbox_image
    )
    for name, network in networks.items():
        peers = peers_of(container, network)
        if len(peers) != 1:
            continue
        proxy = inspect("container", "inspect", peers[0])
        bad += check_proxy(
            proxy,
            name,
            args.proxy_image,
            args.proxy_sha256,
            sha256_of_mount(proxy),
            args.gateway,
            args.gate,
            image_env(proxy),
        )
        # The program is the reviewed one, so its own answers can be believed.
        for command, missing in (
            ("check", "proxy: the gateway does not confirm an inference:local-only token"),
            ("check-gate", "proxy: the gate does not answer as the inference gate"),
        ):
            if docker("exec", peers[0], PROXY_BINARY, command, check_output=False).returncode != 0:
                bad.append(missing)
    return bad


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sandbox_options = ("container", "tools_dir", "gateway", "gate", "proxy_image", "proxy_sha256")
    runner_options = ("runner", "jobs_dir", "results_dir", "keeper_sha256")
    for name in sandbox_options + runner_options:
        parser.add_argument("--" + name.replace("_", "-"))
    parser.add_argument("--sandbox-image")
    parser.add_argument("--allow-env", action="append", default=[])
    args = parser.parse_args(argv)
    if args.sandbox_image is not None and not args.container:
        parser.error("--sandbox-image needs --container")
    wanted = []
    for group, run in ((sandbox_options, attest_sandbox), (runner_options, attest_runner)):
        given = [name for name in group if getattr(args, name)]
        if given and len(given) != len(group):
            parser.error("give all of " + " ".join("--" + n.replace("_", "-") for n in group))
        if given:
            wanted.append(run)
    if not wanted:
        parser.error("nothing to attest: give --container or --runner")
    bad = []
    try:
        for run in wanted:
            bad += run(args)
    except (subprocess.SubprocessError, OSError, ValueError, IndexError, KeyError) as error:
        bad.append(f"cannot inspect: {type(error).__name__}")
    for line in bad:
        print(f"MISSING WALL: {line}")
    if not bad:
        print("walls: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
