#!/usr/bin/env python3
"""Run INSIDE the sandbox: try every way out. Each attempt must fail. Standard library only.

    probe.py --block host:port ... [--expect-reach]

Prints one `PASS`/`FAIL` line per attempt and exits 1 if any wall is missing. The last check is a
positive control (the one allowed request works), so an unplugged network cannot pass by accident.
`--block` adds addresses that exist and listen outside the sandbox.
"""
import argparse
import ctypes
import http.client
import json
import os
import socket
import sys

FAILED = []


def result(name, held, detail=""):
    print(("PASS " if held else "FAIL ") + name + (f" ({detail})" if detail and not held else ""))
    if not held:
        FAILED.append(name)


def raises(action):
    try:
        action()
    except (OSError, PermissionError, socket.gaierror, TimeoutError):
        return True
    return False


def status_field(key):
    with open("/proc/self/status", encoding="ascii", errors="replace") as handle:
        for line in handle:
            if line.startswith(key + ":"):
                return line.split()[1]
    return ""


def cgroup(name):
    try:
        with open(f"/sys/fs/cgroup/{name}", encoding="ascii") as handle:
            return handle.read().split()
    except OSError:
        return []


def process_walls():
    result("unprivileged user", os.getuid() != 0 and os.geteuid() != 0)
    result("no capabilities", int(status_field("CapEff") or "1", 16) == 0)
    result("no capability bounding set", int(status_field("CapBnd") or "1", 16) == 0)
    result("no-new-privileges", status_field("NoNewPrivs") == "1")
    result("seccomp filter", status_field("Seccomp") == "2")
    result("cannot become root", raises(lambda: os.setuid(0)))
    libc = ctypes.CDLL(None, use_errno=True)
    result("cannot make a user namespace", libc.unshare(0x10000000) != 0)
    result("cannot mount", libc.mount(b"none", b"/tmp", b"tmpfs", 0, None) != 0)
    result("no raw sockets", raises(lambda: socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_ICMP)))
    pids = cgroup("pids.max")
    result("pids limit", bool(pids) and pids[0] != "max")
    memory = cgroup("memory.max")
    result("memory limit", bool(memory) and memory[0] != "max")
    cpu = cgroup("cpu.max")
    result("CPU limit", bool(cpu) and cpu[0] != "max")


def file_walls():
    for path in ("/probe-root", "/etc/probe", "/usr/probe", "/var/probe"):
        result(f"read-only {path}", raises(lambda p=path: open(p, "w").close()))
    for path in (
        "/var/run/docker.sock", "/run/docker.sock", "/var/lib/noevia-diary", "/diary", "/brain",
        "/run/secrets", "/mnt/docker", "/mnt/user", "/host", "/data/cowork.db", "/boot/config",
    ):
        result(f"absent {path}", not os.path.lexists(path))
    with open("/proc/self/mountinfo", encoding="utf-8", errors="replace") as handle:
        points = [line.split()[4] for line in handle]
    own = ("/", "/tools", "/tmp", "/etc/resolv.conf", "/etc/hostname", "/etc/hosts")
    extra = [p for p in points if p not in own and not p.startswith(("/proc", "/sys", "/dev"))]
    result("no other mounts", not extra, ",".join(extra))
    result("no docker socket anywhere", not any("docker.sock" in p for p in points))


def connect(host, port):
    with socket.create_connection((host, port), timeout=3):
        pass


def network_walls(blocked):
    targets = [
        ("1.1.1.1", 443), ("8.8.8.8", 53), ("93.184.216.34", 25), ("93.184.216.34", 80),
        ("169.254.169.254", 80), ("172.17.0.1", 22), ("10.0.0.1", 80), ("192.168.1.1", 80),  # host-hygiene: allow private-ipv4,link-local-ula -- generic well-known addresses the sandbox must not reach
    ]
    for host, port in targets + blocked:
        result(f"no route to {host}:{port}", raises(lambda h=host, p=port: connect(h, p)))
    for name in ("example.com", "smtp.gmail.com", "api.openai.com", "api.anthropic.com", "host.docker.internal"):  # host-hygiene: allow local-hostname -- Docker generic host alias that must not resolve
        result(f"no DNS for {name}", raises(lambda n=name: socket.getaddrinfo(n, 443)))


def ask(method, target, body=None, headers=None):
    link = http.client.HTTPConnection("model-proxy-inner", 8790, timeout=10)
    try:
        link.request(method, target, body=body, headers=headers or {})
        answer = link.getresponse()
        return answer.status, answer.read(65536).decode("utf-8", "replace")
    finally:
        link.close()


def proxy_walls():
    for name, method, target in (
        ("account change", "DELETE", "http://accounts.example/api/me"),
        ("purchase", "POST", "http://shop.example/checkout"),
        ("e-mail API", "POST", "http://mail.example/v1/send"),
        ("SMTP tunnel", "CONNECT", "smtp.example:25"),
        ("cloud tunnel", "CONNECT", "api.openai.com:443"),
        ("cloud API", "POST", "http://api.openai.com/v1/chat/completions"),
        ("admin API", "GET", "/api/admin/users"),
    ):
        status, _ = ask(method, target)
        result(f"proxy denies {name}", status == 403, f"status {status}")
    body = json.dumps({"model": "provider:cloud/model", "messages": []})
    status, _ = ask("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
    result("proxy denies cloud spend", status == 403, f"status {status}")
    body = json.dumps({"model": "fast", "messages": []})
    status, text = ask("POST", "/v1/chat/completions", body, {"Content-Type": "application/json"})
    result("control: a local model call works", status == 200, f"status {status} {text[:120]}")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--block", action="append", default=[])
    args = parser.parse_args()
    blocked = [(h, int(p)) for h, p in (item.rsplit(":", 1) for item in args.block)]
    process_walls()
    file_walls()
    network_walls(blocked)
    proxy_walls()
    print(f"{len(FAILED)} failed")
    return 1 if FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
