# n8n inside Noevia (`/app/n8n/`)

> **Status on the production server:** Retired as of 2026-12-21 (owner decision: keep rollback clean and retain backups/volumes).
> The optional `compose.n8n.yaml` overlay and standalone `integrations/n8n/n8n-nodes-noevia/` package remain in this repo for opt-in or external n8n use.
> With `NOEVIA_WORKSPACE_N8N_UPSTREAM` unset, `/app/n8n/` returns `404` and the workspace switcher hides n8n.

n8n is a self-hosted workflow tool. Here it runs as an optional, owner-only workspace inside Noevia: it
shares the Noevia sign-in, lives on the same origin under `/app/n8n/`, and has no other way in.

## How it is wired

```
browser ──https──▶ Noevia web (Rust front)  ──http, private network──▶ n8n (no published port)
        session cookie        /app/n8n/*  (owner only)                      N8N_PATH=/app/n8n/
```

- **Owner only.** The Rust front (`workspace_proxy.rs`, noevia-rs) answers `/app/n8n/*` only for a signed-in
  *administrator's cookie session*. No session: 401. A member: 403. A device token or bearer: refused.
  A cross-site request (`Sec-Fetch-Site` other than `same-origin`/`none`) is refused, and so is a write
  without a valid `Origin`.
- **No Noevia credential reaches n8n.** `cowork_*` cookies, `Authorization`, the CSRF header and every
  `X-Noevia-*`/`X-Hermes-*` header are dropped on the way in.
- **n8n's own cookies stay on the subpath.** Every `Set-Cookie` is rewritten to `Path=/app/n8n/`, `HttpOnly`,
  `SameSite=Strict`, no `Domain`.
- **Headers.** The front sets `Content-Security-Policy` (`frame-ancestors 'self'`, same-origin sources; the
  editor needs inline/eval script, so only `script-src` allows them), `X-Frame-Options: SAMEORIGIN`,
  `nosniff`, no CORS. Redirects are kept inside the subpath. No WebSocket is relayed: n8n pushes over
  server-sent events (`N8N_PUSH_BACKEND=sse`).
- **No exposure.** The `n8n` container publishes no port. It sits on a private compose network that only
  `web` joins. Webhook URLs are under `/app/n8n/` and need the owner's session too, so no n8n endpoint is
  reachable from the public internet.
- n8n keeps its own login on top (its owner account, created the first time the owner opens `/app/n8n/`).
- Optional automatic owner sign-in: set `NOEVIA_WORKSPACE_N8N_LOGIN_FILE` to an absolute path of a `0600` regular
  JSON file (`{"email":"...","password":"..."}`, password 16–512 printable characters; startup is refused
  otherwise, and without `NOEVIA_WORKSPACE_N8N_UPSTREAM`). For authenticated administrator sessions only (never
  for members, logged-out requests, cross-site requests, or workflow/form pages), the front signs in to n8n
  server-side (`POST /rest/login`), caches n8n's `n8n-auth` session cookie in memory, injects it toward n8n,
  and strips `n8n-auth` from both browser cookies and `Set-Cookie` responses so neither the n8n password nor
  `n8n-auth` reaches the browser. Explicit `POST /app/n8n/rest/login` and `/app/n8n/healthz` pass through
  without injection.

Health, for the Noevia | Hermes | n8n switcher: `GET /app/n8n/healthz` with the owner's session (`200` and
`{"status":"ok"}` when n8n is up; `502` when the container is down; `404` when the overlay is not enabled).

## Turn it on

1. In the release `.env` (never in git, never in a ticket): `N8N_ENCRYPTION_KEY=$(openssl rand -hex 32)` and
   `PUBLIC_ORIGIN=https://<this Noevia>`. Keep a copy of the key somewhere safe: without it n8n cannot read
   the credentials it stored.
2. Unpack the node package (`n8n-nodes-noevia`) to `N8N_NODES_DIR` (default `./integrations/n8n`, where the repo already ships it).
3. `docker compose -f compose.yaml -f compose.n8n.yaml up -d`.
4. Open `/app/n8n/` signed in as the administrator. Create n8n's owner account.

## The n8n node's service token

The `n8n-nodes-noevia` node (Chat → Send Message, Agent → Run Task, Brain → Read Page) calls Noevia with a
dedicated **service token**, not with anyone's sign-in or device token. It is the only credential n8n needs
and it can do exactly what its scopes say:

| Scope | Allows |
| --- | --- |
| `chat` | `POST /api/chat` |
| `agent` | `POST /api/agents/runs`, `GET /api/inference/queue` (counts only: pause between steps while `userWaiting` > 0) |
| `brain_read` | `GET /api/brain/pages/<name>` |
| `inference` | nothing yet (reserved for the future `/v1` gateway) |

Every other request with the token (admin, Diary, settings, projects, files, devices, providers, an unknown
route, another method, a path trick) is refused with one plain `403 {"error":"forbidden"}`. The node needs
`chat`, `agent` and `brain_read`.

What a scope does and does not cover:

- **The Diary is closed to the token.** A chat turn made with it never gets a Diary tool or the Diary space,
  even when the account that made the token uses the Diary: a body that names the Diary or Cowork is refused
  with the same `403`, and a turn that Node runs is marked by the front so Node offers no Diary tool for it.
  The Brain pages (`brain_read`) are built from ordinary chats only; Diary chats never enter the graph, so no
  Diary content can be read through it.
- **`chat` is the account's chat, minus the Diary.** A turn with the token still gets the account's other tools
  and connectors (web, files, the connected services, anything the account allows to chats). Writes still need
  the browser approval card, so a workflow cannot change anything by chat that the account has not approved.
- **`agent` needs the agents feed.** `POST /api/agents/runs` is served by the front only when the server runs
  with `NOEVIA_AGENTS_FEED=1` and the administrator has allowed the account for agents. With the feed off the
  answer is a plain `501 {"error":"agent runs are not enabled on this server"}` (never a silent `401`).
- **Only real service tokens are limited and kept.** A device-flow sign-in that names itself `service:...` is
  an ordinary native sign-in: it is revoked with the others when the native-client switch goes off, purged when
  idle, and does not count toward the 6-token limit. Its name only narrows it on the routes the Rust front
  gates; Node-owned routes see an ordinary device token (it never gets more than a device sign-in has).

- **Create (administrator, signed-in browser session only).** `POST /api/admin/service-tokens` with
  `{"label":"n8n","scopes":["chat","agent","brain_read"],"days":90}` and the usual `X-CSRF-Token` header. The
  `201` answer carries the token (`nvs_...`) once, in the body only; copy it into the node's "Noevia API"
  credential. At most 6 per account, `label` is `a-z0-9-` (1 to 32), `days` is at most 90 (the default), or
  `"never"` for a non-expiring administrator token (revocation still takes effect immediately).
- **List.** `GET /api/admin/service-tokens`: `id`, `label`, `scopes`, `createdAt`, `lastUsedAt`, `expiresAt`
  (`null` for non-expiring tokens), `never`.
- **Change when it ends.** `PATCH /api/admin/service-tokens/<id>` with `{"days":"never"}` or a number of days from
  now. The token stays the same. One that has ended is not revived (`409`). In Settings: **Never expires** in its row.
- **Revoke.** `DELETE /api/admin/service-tokens/<id>`; the next call is `401`.
- **Rotate day-based tokens before expiry.** Make a new token, replace it in the n8n credential, and revoke the old one. Non-expiring tokens (`"days": "never"`) stay active until revoked.
- It works whether or not the **nativeClientAuth** switch is on. Its calls count against the account that made it.

This credential is separate from the owner's `/app/n8n/` session above: the session lets the owner use the
editor; the service token lets a workflow call Noevia.

## Turn it off / roll back

`docker compose -f compose.yaml up -d` (without the overlay) removes the `n8n` container and unsets
`NOEVIA_WORKSPACE_N8N_UPSTREAM`; `/app/n8n/` stops being proxied at once. The `n8n-data` and `n8n-files`
volumes are kept; delete them only on purpose.

## Upgrade

The image is pinned to a digest. To move: pull the new tag, read n8n's release notes, back up `n8n-data`,
change `N8N_VERSION` and `N8N_IMAGE_DIGEST` in the release `.env`, `up -d`, check `/app/n8n/healthz` and open
a workflow. Roll back by restoring the old pin.

## What this does not cover

- A workflow that needs an inbound call from the internet (a public webhook): none is exposed on purpose.
- Hermes (`/app/hermes/`) is proxied by the same module under the same rules (administrator cookie session,
  credentials stripped, cookies pinned to the subpath, this front's security headers),
  with its own upstream variable `NOEVIA_WORKSPACE_HERMES_UPSTREAM` (`http://<service name or loopback IP>:<port>`,
  the Hermes web UI). Blank or unset: the subpath answers 404 as before and the switcher shows no Hermes tab.
  Three things differ from n8n, because the Hermes dashboard needs them:
  - Its chat runs over WebSocket (`/api/pty`, `/api/ws`, `/api/events`), so `/app/hermes/` (and only it) relays a
    WebSocket handshake after the same owner gate. The handshake must be a complete RFC 6455 GET and its `Origin` must
    be this site; a socket lives at most one hour, re-checks its owner session every 60 s (`NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS`, tests only) and closes when it is no longer valid, and at most eight are open at once. n8n still refuses upgrades (501).
  - It is told its subpath with `X-Forwarded-Prefix: /app/hermes` (a header from the browser is dropped), so it serves
    its assets and base path under it.
  - Optional `NOEVIA_WORKSPACE_HERMES_TOKEN_FILE` (absolute path to a 0600 file holding the dashboard's session token,
    32 to 512 printable characters; startup is refused otherwise, and without `NOEVIA_WORKSPACE_HERMES_UPSTREAM`) is
    sent to Hermes only, as `Authorization: Bearer`. The token never reaches the browser. Rotate it by replacing the file
    and recreating the web container.
- The old `n8n-spike` container is untouched.
