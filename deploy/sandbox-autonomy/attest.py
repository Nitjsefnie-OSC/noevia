#!/usr/bin/env python3
"""Refuse automatic approval unless a running sandbox really has the walls of compose.yaml.

    attest.py --container NAME --tools-dir /abs/tools

Reads `docker inspect` of the container and its network. Exit 0 and `walls: ok`, or exit 1 and one
line per missing wall. Anything it cannot read is a missing wall.
"""
import argparse
import json
import re
import subprocess
import sys

SECRET_ENV = re.compile(r"(TOKEN|SECRET|PASSWORD|PASSWD|CREDENTIAL|COOKIE|PRIVATE|_KEY$|APIKEY)", re.I)
# Placeholders that are not credentials.
HARMLESS = {("OPENAI_API_KEY", "none")}
PEER = "model-proxy-inner"


def check(container, networks, tools_dir):
    """`container` and each of `networks` (name -> inspect) as docker returns them."""
    bad = []
    host = container.get("HostConfig") or {}
    config = container.get("Config") or {}

    user = str(config.get("User") or "")
    uid = user.split(":")[0]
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
    options = host.get("SecurityOpt") or []
    if not any(o.startswith("no-new-privileges") and not o.endswith("false") for o in options):
        bad.append("no-new-privileges is off")
    if any("unconfined" in o for o in options):
        bad.append("seccomp or apparmor is unconfined")
    for key, label in (("PidsLimit", "pids"), ("Memory", "memory"), ("NanoCpus", "CPU")):
        if not isinstance(host.get(key), int) or host[key] <= 0:
            bad.append(f"no {label} limit")
    if host.get("PidMode") not in ("", None):
        bad.append("shares a PID namespace")
    if host.get("IpcMode") not in ("", "private"):
        bad.append("shares an IPC namespace")
    if host.get("UTSMode") not in ("", None):
        bad.append("shares the host name namespace")
    if host.get("UsernsMode") == "host" and uid == "0":
        bad.append("shares the user namespace")
    for key in ("Devices", "DeviceRequests", "DeviceCgroupRules", "VolumesFrom", "GroupAdd", "PortBindings"):
        if host.get(key):
            bad.append(f"{key} is not empty")

    mounts = container.get("Mounts")
    if not isinstance(mounts, list):
        bad.append("mounts cannot be read")
        mounts = []
    seen_tools = False
    for mount in mounts:
        if mount.get("Type") == "tmpfs":
            continue
        source, target = str(mount.get("Source")), str(mount.get("Destination"))
        if mount.get("Type") == "bind" and target == "/tools" and source == tools_dir:
            seen_tools = True
            continue
        bad.append(f"unexpected mount at {target}")
    if not seen_tools:
        bad.append("the tools folder is not the expected one")

    for entry in config.get("Env") or []:
        name, _, value = entry.partition("=")
        if SECRET_ENV.search(name) and value and (name, value) not in HARMLESS:
            bad.append(f"environment holds a credential-like variable {name}")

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
        peers = network.get("Containers")
        if not isinstance(peers, dict):
            bad.append(f"network {name}: peers cannot be read")
            continue
        others = [p.get("Name", "") for key, p in peers.items() if key != container.get("Id")]
        if len(others) != 1 or "model-proxy" not in others[0]:
            bad.append(f"network {name}: the only other peer must be the model proxy")
    if host.get("NetworkMode") in ("host", "bridge") or str(host.get("NetworkMode")).startswith("container:"):
        bad.append("uses a shared network mode")
    return bad


def inspect(*args):
    out = subprocess.run(["docker", *args], check=True, capture_output=True, text=True, timeout=30).stdout
    return json.loads(out)[0]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--container", required=True)
    parser.add_argument("--tools-dir", required=True)
    args = parser.parse_args(argv)
    try:
        container = inspect("container", "inspect", args.container)
        names = (container.get("NetworkSettings") or {}).get("Networks") or {}
        networks = {name: inspect("network", "inspect", name) for name in names}
        bad = check(container, networks, args.tools_dir)
    except (subprocess.SubprocessError, OSError, ValueError, IndexError) as error:
        bad = [f"cannot inspect: {type(error).__name__}"]
    for line in bad:
        print(f"MISSING WALL: {line}")
    if not bad:
        print("walls: ok")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
