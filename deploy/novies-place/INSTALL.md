# Installing Novie's Place (`tideline-ingest` — Option A1)

This guide sets up the push-only forced-command snapshot receiver on the server so the
`web` container (`uid 10001:10001`) only mounts the snapshot directory `:ro`. Zero inbound
HTTP write routes are added, zero `nvs_*` tokens are required, and updates keep working
during a 24-hour whole-account Diary-read lock.

Replace placeholders (`<PRODUCER_ADDRESS>`, `<SERVER_ADDRESS>`, `<PUBLIC_KEY>`,
`<compose-dir>`, `<env-file>`, `<project>`) during rollout. Never commit real keys,
addresses, or hostnames.

## Choose the path for your server first

| Server | Follow | State |
|---|---|---|
| **Unraid** (the live instance named in [DEPLOY.md](../../DEPLOY.md)) | 1, **3**, 4, 6 to 8 | **Not tested on Unraid** |
| Linux with systemd and a persistent root filesystem (Debian, Ubuntu and similar) | 1, **2**, 4, 5 to 8 | Commands for Debian and Ubuntu |

Do **not** run section 2 on Unraid. Unraid loads its system into memory at each boot, so
accounts, `/etc/ssh` and `/usr/local/bin` changes are lost on restart, there is no
`systemctl`, and its SSH service is set up for `root` only.

## Limits to know

- A snapshot is at most **64 KiB** (65,536 UTF-8 bytes) and 4,000 `<` characters. The
  receiver and the server enforce the same numbers. Real snapshots are about 1 KB.
- The secret-shape check is **best effort**. It reads the source and entity-decoded text,
  not what a browser renders, so a token split by empty elements, zero-width or
  soft-hyphen characters, non-breaking spaces or CSS `content` still displays. It catches
  accidents; it is not protection against a producer that is trying to hide a token.

## 1. Create the producer key

On the producer host, generate a dedicated Ed25519 key pair (do **not** reuse an existing
SSH key):

```bash
ssh-keygen -t ed25519 -N "" -C "tideline-push" -f ~/.ssh/id_tideline_push
chmod 600 ~/.ssh/id_tideline_push
awk '{print $2}' ~/.ssh/id_tideline_push.pub   # this is <PUBLIC_KEY>
```

## 2. Receiver on a systemd Linux server (not Unraid)

```bash
# Unprivileged system account with /bin/sh (OpenSSH runs a forced command through the
# account's shell). The password field "*" allows no password login and, unlike a locked
# account ("!"), still allows key login when sshd has "UsePAM no".
useradd --system --create-home --home-dir /var/lib/tideline-push --shell /bin/sh tideline-push
usermod -p '*' tideline-push

# Setgid 2750 target directory owned by tideline-push:10001 so new snapshot files
# inherit group 10001 automatically:
install -d -o tideline-push -g 10001 -m 2750 /srv/novies-place

# Install receiver script (root-owned, read+exec only):
install -o root -g root -m 0755 deploy/novies-place/tideline-ingest /usr/local/bin/tideline-ingest

# Root-owned AuthorizedKeysFile directory (tideline-push cannot modify its own keys):
install -d -o root -g root -m 0755 /etc/ssh/authorized_keys.d
```

Create `/etc/ssh/sshd_config.d/tideline-push.conf` (mode `0644`, owned by `root:root`):

```sshd_config
Match User tideline-push
    ForceCommand /usr/local/bin/tideline-ingest --dir /srv/novies-place
    AuthorizedKeysFile /etc/ssh/authorized_keys.d/tideline-push
    PasswordAuthentication no
    KbdInteractiveAuthentication no
    PermitTTY no
    AllowTcpForwarding no
    AllowAgentForwarding no
    X11Forwarding no
    ClientAliveInterval 30
    ClientAliveCountMax 2
```

Validate, then reload OpenSSH. A rejected file is removed: left in place it would stop
`sshd` from starting at the next restart or reboot, cutting off all SSH access.

```bash
if sshd -t; then
  systemctl reload ssh
else
  rm /etc/ssh/sshd_config.d/tideline-push.conf
  echo "sshd rejected the config; it was removed" >&2
fi
```

Then install the key: copy `deploy/novies-place/authorized_keys.template` to
`/etc/ssh/authorized_keys.d/tideline-push` (mode `0644`, owned by `root:root`) and
substitute `<PRODUCER_ADDRESS>` and `<PUBLIC_KEY>`. Keep
`restrict,from="<PRODUCER_ADDRESS>",command="/usr/local/bin/tideline-ingest --dir /srv/novies-place"`
verbatim.

Confirm `id tideline-push` has no sudo privileges, no Docker group membership, and no read
access to any Noevia state or Diary directory.

## 3. Receiver on Unraid (not tested on Unraid)

The receiver runs as a small container with its own `sshd`, so the server's SSH service,
accounts and system files are not touched and nothing has to survive in memory. Files used:
[`unraid/Dockerfile`](unraid/Dockerfile), [`unraid/sshd_config`](unraid/sshd_config) and
[`unraid/compose.override.example.yml`](unraid/compose.override.example.yml).

The image, a push over SSH, the refusals and the dropped capabilities were checked with
Docker on an ordinary Linux host. **Not tested on Unraid:** Compose Manager, ownership and
the setgid bit on `/mnt/user` shares, the source address `sshd` sees through Unraid's
Docker network, and behaviour after a reboot or array stop.

1. Build the image from a checkout of this repository, on the server or on another machine
   followed by `docker save noevia-tideline-push:local | ssh <server> docker load`. The
   build fails if `sshd` rejects the config.

   ```bash
   docker build -f deploy/novies-place/unraid/Dockerfile -t noevia-tideline-push:local deploy/novies-place
   ```

2. Create the directories. Do not run Unraid's "New Permissions" tool over them.

   ```bash
   base=/mnt/user/appdata
   install -d -o root -g root -m 0755 "$base/novies-place-push" "$base/novies-place-push/keys"
   install -d -o root -g root -m 0700 "$base/novies-place-push/hostkeys"
   install -d -o 10002 -g 10001 -m 2750 "$base/novies-place"
   ```

3. Copy `deploy/novies-place/authorized_keys.template` to
   `/mnt/user/appdata/novies-place-push/keys/authorized_keys` (mode `0644`, `root:root`) and
   substitute `<PRODUCER_ADDRESS>` and `<PUBLIC_KEY>`. The `--dir /srv/novies-place` in it is
   the path inside the container; keep it verbatim.

4. Compose Manager keeps a stack's files under `/boot/config/plugins/compose.manager/projects/`,
   and its override is named **`docker-compose.override.yml`**, not `compose.override.yaml`.
   Open the stack's editor to confirm which files and environment file it really reads, back
   them up, then **merge** `unraid/compose.override.example.yml` into that override: add the
   `tideline-push` service and network, and add the two variables and one volume to the
   existing `web` entry. Replace `<SERVER_ADDRESS>`. Turn on autostart for the stack.

5. Enable the flag in the stack's environment file (`<env-file>`), then apply through the
   operator's installed preflight entry point, as [docs/deployment.md](../../docs/deployment.md)
   requires. Only `tideline-push` and `web` need to be created again.

   ```bash
   env_file=<env-file>
   touch "$env_file"
   sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' "$env_file"
   # A file without a final newline would otherwise glue the flag onto the last value.
   [ -z "$(tail -c1 "$env_file")" ] || echo >> "$env_file"
   echo 'NOEVIA_WORKSPACE_NOVIE_PLACE=1' >> "$env_file"
   ```

6. `docker logs` for the `tideline-push` container shows each login. If a correct key is
   refused because of `from=`, the log line names the source address `sshd` saw; put that
   address (not a wildcard) in `authorized_keys`.

## 4. Smoke-test with a synthetic payload

From the producer host (**on Unraid add `-p 2222` to both `ssh` commands**):

```bash
printf '{"snapshot_html":"<!doctype html><html><body><p>Hello shore</p></body></html>","caption":"Synthetic test","generated_at":"%s","object_count":1,"cap":60}\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  | ssh -i ~/.ssh/id_tideline_push -o IdentitiesOnly=yes -o BatchMode=yes tideline-push@<SERVER_ADDRESS>
```

Verify forced-command confinement (must fail closed and never execute `id`):

```bash
ssh -i ~/.ssh/id_tideline_push -o IdentitiesOnly=yes -o BatchMode=yes tideline-push@<SERVER_ADDRESS> "id" </dev/null
```

Verify on the server, in `/srv/novies-place` (Unraid: `/mnt/user/appdata/novies-place`):

- `snapshot.html` and `meta.json` exist with mode `0640`, group `10001`, so `uid 10001` can
  read them. The owner is `tideline-push` (Unraid: uid `10002`).
- No `.tmp.*` files remain.

## 5. Enable the web feature flag on a systemd server (default OFF, driven by `.env`)

In `<compose-dir>/compose.override.yaml` under `web`, read the flag from `.env` so
one-command rollback genuinely disables it:

```yaml
services:
  web:
    environment:
      NOEVIA_WORKSPACE_NOVIE_PLACE: "${NOEVIA_WORKSPACE_NOVIE_PLACE:-0}"
      NOEVIA_WORKSPACE_NOVIE_PLACE_DIR: /srv/novies-place
    volumes:
      - /srv/novies-place:/srv/novies-place:ro
```

Enable the flag in `<compose-dir>/.env` and recreate only the `web` service:

```bash
env_file=<compose-dir>/.env
touch "$env_file"
sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' "$env_file"
# A file without a final newline would otherwise glue the flag onto the last value.
[ -z "$(tail -c1 "$env_file")" ] || echo >> "$env_file"
echo 'NOEVIA_WORKSPACE_NOVIE_PLACE=1' >> "$env_file"
docker compose -p cowork up -d --no-deps web
```

(Unraid: this is done in section 3.)

## 6. Slot 3 precedence with `n8n`

`Novie's Place` and `n8n` share `Alt+3`. `Novie's Place` takes precedence whenever
`workspaceNoviesPlace` is on (or `/app/novies-place/` is up): the UI never offers,
probes, or renders both tabs at the same time. When `NOEVIA_WORKSPACE_NOVIE_PLACE`
is off, `n8n` retains its existing fallback visibility.

## 7. Verification checklist

- `python3 deploy/novies-place/test_tideline_ingest.py` passes where `sshd` is installed
  (it runs `sshd -t` on both SSH configs in this directory).
- Owner browser session sees **Novie's Place** (`Alt+3`, `#/workspace/novies-place`).
- Direct navigation to `/app/novies-place/` returns `Content-Security-Policy: sandbox; ...`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store, private`, and `Vary: Cookie`.
- Anonymous callers receive `401`; non-admin members, `nvs_*` service tokens, `nva_*` device tokens, and legacy tokens receive `403`.
- Settings > Service tokens displays the 3-line Diary-read lock note (even with the tab flag off).
- Browser network panel shows zero external requests and zero console errors.

## 8. Rollback

Rollback hides the tab and stops serving `/app/novies-place/*`; snapshot files stay on disk.

**systemd server** — remove the flag (the override falls back to `0`) and recreate `web`:

```bash
sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' <compose-dir>/.env && docker compose -p cowork up -d --no-deps web
```

**Unraid** (not tested on Unraid) — remove the same line from `<env-file>`, stop the receiver
with `docker compose -p <project> stop tideline-push`, and recreate `web` through the
installed preflight entry point.
