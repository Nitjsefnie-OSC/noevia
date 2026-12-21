# Installing Novie's Place (`tideline-ingest` — Option A1)

This guide sets up the push-only forced-command snapshot receiver on the server so the
`web` container (`uid 10001:10001`) only mounts `/srv/novies-place:ro`. Zero inbound HTTP
write routes are added, zero `nvs_*` tokens are required, and updates keep working during
a 24-hour whole-account Diary-read lock.

Replace placeholders (`<PRODUCER_ADDRESS>`, `<SERVER_ADDRESS>`, `<PUBLIC_KEY>`, `<compose-dir>`)
during rollout. Never commit real keys, addresses, or hostnames.

## 1. Create the unprivileged receiver account, directory, script, and SSH confinement

```bash
# Unprivileged system account with /bin/sh (required by OpenSSH so forced-command
# runs via "<shell> -c <command>") and a locked password (no password login possible):
useradd --system --create-home --home-dir /var/lib/tideline-push --shell /bin/sh tideline-push
passwd -l tideline-push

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
    PermitUserEnvironment no
    ClientAliveInterval 30
    ClientAliveCountMax 2
```

Validate and reload OpenSSH:

```bash
sshd -t && systemctl reload ssh
```

Confirm `id tideline-push` has:
- no sudo privileges,
- no Docker group membership,
- no read access to any Noevia state or Diary directory.

## 2. Install the forced-command `authorized_keys` entry

1. Generate a dedicated Ed25519 key pair on the producer host (do **not** reuse an existing SSH key):
   ```bash
   ssh-keygen -t ed25519 -N "" -C "tideline-push" -f ~/.ssh/id_tideline_push
   chmod 600 ~/.ssh/id_tideline_push
   ```
2. Copy `deploy/novies-place/authorized_keys.template` to `/etc/ssh/authorized_keys.d/tideline-push` (mode `0644`, owned by `root:root`).
3. Substitute `<PRODUCER_ADDRESS>` and `<PUBLIC_KEY>`. Keep `restrict,from="<PRODUCER_ADDRESS>",command="/usr/local/bin/tideline-ingest --dir /srv/novies-place"` verbatim.

## 3. Smoke-test with a synthetic payload

From the producer host:

```bash
printf '{"snapshot_html":"<!doctype html><html><body><p>Hello shore</p></body></html>","caption":"Synthetic test","generated_at":"%s","object_count":1,"cap":60}\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  | ssh -i ~/.ssh/id_tideline_push -o IdentitiesOnly=yes -o BatchMode=yes tideline-push@<SERVER_ADDRESS>
```

Verify forced-command confinement (must fail closed and never execute `id`):

```bash
ssh -i ~/.ssh/id_tideline_push -o IdentitiesOnly=yes -o BatchMode=yes tideline-push@<SERVER_ADDRESS> "id" </dev/null
```

Verify on the server:
- `/srv/novies-place/snapshot.html` and `/srv/novies-place/meta.json` exist with mode `0640`, owned by `tideline-push:10001`, readable by `uid 10001` (group `10001`).
- No `.tmp.*` files remain.

## 4. Enable the web feature flag (default OFF, driven by `.env`)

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
printf 'NOEVIA_WORKSPACE_NOVIE_PLACE=1\n' >> <compose-dir>/.env
docker compose -p cowork up -d --no-deps web
```

### Slot 3 precedence with `n8n`

`Novie's Place` and `n8n` share `Alt+3`. `Novie's Place` takes precedence whenever
`workspaceNoviesPlace` is on (or `/app/novies-place/` is up): the UI never offers,
probes, or renders both tabs at the same time. When `NOEVIA_WORKSPACE_NOVIE_PLACE`
is off, `n8n` retains its existing fallback visibility.

## 5. Verification checklist

- Owner browser session sees **Novie's Place** (`Alt+3`, `#/workspace/novies-place`).
- Direct navigation to `/app/novies-place/` returns `Content-Security-Policy: sandbox; ...`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `Cache-Control: no-store, private`, and `Vary: Cookie`.
- Anonymous callers receive `401`; non-admin members, `nvs_*` service tokens, `nva_*` device tokens, and legacy tokens receive `403`.
- Settings > Service tokens displays the 3-line Diary-read lock note (even with the tab flag off).
- Browser network panel shows zero external requests and zero console errors.

## 6. One-command rollback

Disable the flag in `.env` (override falls back to `0`) and recreate `web` (hides the
tab and stops serving `/app/novies-place/*` immediately; leaves snapshot files untouched on disk):

```bash
sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' <compose-dir>/.env && docker compose -p cowork up -d --no-deps web
```
