#!/usr/bin/env python3
"""Preflight guard for inference-gate published ports (noevia#4178).

Refuses bare ports (e.g. `18000`) and wildcard binds (`0.0.0.0`, `::`, `*`) so the
inference gate is never accidentally exposed on all interfaces (such as VPN/tailnet links)
or outside per-destination DOCKER-USER firewall rules.

Usage:
  docker compose -f ... -f deploy/examples/inference-gate.override.yml config --format json \
    | python3 deploy/tools/check-inference-gate-publish.py
  python3 deploy/tools/check-inference-gate-publish.py --env-file /path/to/.env
  python3 deploy/tools/check-inference-gate-publish.py --value 192.0.2.10:18000
"""
import argparse
import ipaddress
import json
from pathlib import Path
import sys


def _valid_ip(host_ip: str) -> bool:
    if not isinstance(host_ip, str):
        return False
    ip_text = host_ip.strip()
    if ip_text.startswith('[') and ip_text.endswith(']'):
        ip_text = ip_text[1:-1]
    if not ip_text or ip_text == '*':
        return False
    try:
        addr = ipaddress.ip_address(ip_text)
    except ValueError:
        return False
    # Unwrap IPv4-mapped IPv6 addresses (e.g. ::ffff:0.0.0.0) before the wildcard check so
    # Python < 3.13 refuses ::ffff:0.0.0.0 identically to 0.0.0.0 while allowing ::ffff:127.0.0.1.
    if isinstance(addr, ipaddress.IPv6Address) and addr.ipv4_mapped is not None:
        addr = addr.ipv4_mapped
    return not addr.is_unspecified


def _valid_port(port) -> bool:
    s = str(port).strip()
    return s.isascii() and s.isdecimal() and 1 <= int(s) <= 65535


def valid_gate_publish(value: str) -> bool:
    """True iff INFERENCE_GATE_PUBLISH names an explicit non-wildcard IP and TCP port."""
    if not isinstance(value, str):
        return False
    v = value.strip()
    if not v or ':' not in v:
        return False
    if v.startswith('['):
        if ']:' not in v:
            return False
        ip_part, port = v[1:].split(']:', 1)
    else:
        ip_part, port = v.rsplit(':', 1)
    return _valid_ip(ip_part) and _valid_port(port)


def _check_short_port(entry: str) -> str | None:
    s = entry.strip()
    if '/' in s:
        s = s.split('/', 1)[0]
    # Short syntax with host_ip is `<ipv4>:<host_port>:<container_port>` or
    # `[<ipv6>]:<host_port>:<container_port>`. A bare `18000:8080` has only one colon.
    if s.startswith('['):
        if ']:' not in s:
            return f"inference-gate port {entry!r} must bind an explicit non-wildcard IP:port"
        ip_part, rest = s[1:].split(']:', 1)
        parts = rest.split(':')
        if len(parts) != 2 or not _valid_ip(ip_part) or not _valid_port(parts[0]):
            return f"inference-gate port {entry!r} must bind an explicit non-wildcard IP:port"
        return None
    parts = s.split(':')
    if len(parts) != 3 or not _valid_ip(parts[0]) or not _valid_port(parts[1]):
        return (
            f"inference-gate port {entry!r} must bind an explicit non-wildcard IP:port "
            "(refusing bare port or wildcard 0.0.0.0/::/*)"
        )
    return None


def validate_compose_config(config: dict) -> list[str]:
    """Validate services.inference-gate.ports in rendered `docker compose config --format json`."""
    if not isinstance(config, dict) or not isinstance(config.get('services'), dict):
        return ['Compose JSON is missing a services mapping.']
    gate = config['services'].get('inference-gate')
    if not isinstance(gate, dict):
        return []
    ports = gate.get('ports')
    if not ports:
        return []
    if not isinstance(ports, list):
        return ['inference-gate ports must be a list.']
    errors: list[str] = []
    for entry in ports:
        if isinstance(entry, str):
            err = _check_short_port(entry)
            if err:
                errors.append(err)
            continue
        if not isinstance(entry, dict):
            errors.append('inference-gate has an unrecognised port entry.')
            continue
        host_ip = entry.get('host_ip') or ''
        published = entry.get('published')
        if not _valid_ip(host_ip):
            errors.append(
                f"inference-gate publishes port {published!r} with disallowed host_ip {host_ip!r}; "
                "bind an explicit non-wildcard IP (never bare port, 0.0.0.0, ::, or *)."
            )
        elif not _valid_port(published):
            errors.append(f"inference-gate publishes invalid port {published!r}.")
    return errors


def validate_env_file(path: Path) -> list[str]:
    """Validate INFERENCE_GATE_PUBLISH in a Compose .env file."""
    value = None
    for raw in path.read_text().splitlines():
        line = raw.strip()
        if not line or line.startswith('#'):
            continue
        if line.startswith('export '):
            line = line[7:].strip()
        if line.startswith('INFERENCE_GATE_PUBLISH='):
            v = line.split('=', 1)[1].strip()
            if len(v) >= 2 and v[0] == v[-1] and v[0] in ('"', "'"):
                v = v[1:-1]
            value = v
    if value is None:
        return ['INFERENCE_GATE_PUBLISH is not set in the env file.']
    if not valid_gate_publish(value):
        return [
            f"INFERENCE_GATE_PUBLISH={value!r} must name an explicit non-wildcard IP:port "
            "(never bare port, 0.0.0.0, [::], or *)."
        ]
    return []


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--config-json', help='Path to `docker compose config --format json` output (default: stdin)')
    mode.add_argument('--env-file', type=Path, help='Validate INFERENCE_GATE_PUBLISH in this .env file')
    mode.add_argument('--value', help='Validate a single INFERENCE_GATE_PUBLISH value')
    args = parser.parse_args(argv)

    if args.value is not None:
        if valid_gate_publish(args.value):
            print('PASS: INFERENCE_GATE_PUBLISH binds an explicit non-wildcard IP:port.')
            return 0
        print(
            f"BLOCKED: INFERENCE_GATE_PUBLISH={args.value!r} must bind an explicit non-wildcard IP:port "
            "(never bare port, 0.0.0.0, [::], or *).",
            file=sys.stderr,
        )
        return 1

    if args.env_file is not None:
        try:
            errors = validate_env_file(args.env_file)
        except OSError as exc:
            print(f"BLOCKED: could not read env file: {exc}", file=sys.stderr)
            return 1
    else:
        try:
            raw = sys.stdin.read() if not args.config_json or args.config_json == '-' else Path(args.config_json).read_text()
            config = json.loads(raw)
        except (OSError, json.JSONDecodeError) as exc:
            print(f"BLOCKED: could not parse Compose JSON: {exc}", file=sys.stderr)
            return 1
        errors = validate_compose_config(config)

    if errors:
        for err in errors:
            print(f"BLOCKED: {err}", file=sys.stderr)
        return 1
    print('PASS: inference-gate published ports bind explicit non-wildcard IP:port addresses.')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
