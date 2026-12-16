#!/usr/bin/env python3
"""Refuse automatic approval unless a running sandbox really has the walls of compose.yaml.

    attest.py --container NAME --tools-dir /abs/tools \
              --proxy-image IMAGE@sha256:... --proxy-sha256 HEX [--allow-env NAME ...]

Reads `docker inspect` of the sandbox, its network, the one peer on that network and that peer's
networks, then asks the peer whether its token holds local inference and nothing else. Exit 0 and
`walls: ok`, or exit 1 and one line per missing wall. Anything it cannot read is a missing wall.

`--proxy-sha256` is the digest of the sandbox-model-proxy binary that was reviewed and built.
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
    "SMP_GATEWAY": None,  # the operator's address
    "SMP_GATE": None,
    "SMP_GATEWAY_TOKEN_FILE": "/run/smp/gateway-token",
    "SMP_GATE_TOKEN_FILE": "/run/smp/gate-token",
}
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


def check(container, networks, tools_dir, image_env=(), allow_env=()):
    """The sandbox and each of its `networks` (name -> inspect), as docker returns them."""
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


def check_proxy(proxy, inner, image, digest, mounted_digest, image_env=()):
    """The one peer. `inner` is the sandbox's network name; `mounted_digest` the sha256 of the
    file mounted as its program (None when unreadable)."""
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
    attached = (proxy.get("NetworkSettings") or {}).get("Networks") or {}
    if inner not in attached or len(attached) != 2:
        bad.append("proxy: must be on the sandbox's network and exactly one other")
    return bad


def docker(*args, check_output=True):
    return subprocess.run(["docker", *args], check=check_output, capture_output=True, text=True, timeout=60)


def inspect(*args):
    return json.loads(docker(*args).stdout)[0]


def image_env(container):
    config = inspect("image", "inspect", container["Image"]).get("Config") or {}
    return config.get("Env") or []


def sha256_of_mount(proxy):
    for mount in proxy.get("Mounts") or []:
        if mount.get("Destination") == PROXY_BINARY:
            try:
                with open(mount["Source"], "rb") as handle:
                    return hashlib.sha256(handle.read()).hexdigest()
            except (OSError, KeyError):
                return None
    return None


def attest(args):
    container = inspect("container", "inspect", args.container)
    names = (container.get("NetworkSettings") or {}).get("Networks") or {}
    networks = {name: inspect("network", "inspect", name) for name in names}
    bad = check(container, networks, args.tools_dir, image_env(container), args.allow_env)
    for name, network in networks.items():
        peers = peers_of(container, network)
        if len(peers) != 1:
            continue
        proxy = inspect("container", "inspect", peers[0])
        bad += check_proxy(
            proxy, name, args.proxy_image, args.proxy_sha256, sha256_of_mount(proxy), image_env(proxy)
        )
        # The program is the reviewed one, so its own answer about its token can be believed.
        if docker("exec", peers[0], PROXY_BINARY, "check", check_output=False).returncode != 0:
            bad.append("proxy: the gateway does not confirm an inference:local-only token")
    return bad


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--container", required=True)
    parser.add_argument("--tools-dir", required=True)
    parser.add_argument("--proxy-image", required=True)
    parser.add_argument("--proxy-sha256", required=True)
    parser.add_argument("--allow-env", action="append", default=[])
    args = parser.parse_args(argv)
    try:
        bad = attest(args)
    except (subprocess.SubprocessError, OSError, ValueError, IndexError, KeyError) as error:
        bad = [f"cannot inspect: {type(error).__name__}"]
    for line in bad:
        print(f"MISSING WALL: {line}")
    if not bad:
        print("walls: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
