# n8n-nodes-noevia

A small n8n node for Noevia. Plain CommonJS, no build step, no runtime dependencies (built-in `fetch` only).

## Operations (only these three)

| Resource | Operation | Request |
| --- | --- | --- |
| Chat | Send Message | `POST {baseUrl}/api/chat` (SSE reply). Returns `{ text, events }`. |
| Agent | Run Task | `POST {baseUrl}/api/agents/runs` with `{"kind":"brief"}`. Returns the server answer, e.g. `{ "runId": "..." }`. |
| Brain | Read Page | `GET {baseUrl}/api/brain/pages/:name`. Returns `{ name, page }`. |

Every operation sends `Authorization: Bearer <token>`. Chat send and agent run are writes; the Noevia answer is returned as-is (after redaction). The node has no shell and no file access.

Safety limits in `lib/client.js`:

- Only `http` or `https` to the host in the credential. A base URL with a user name or password, a query or a fragment is refused.
- Redirects are never followed (any 3xx is an error), so a request cannot move to another origin.
- Response size cap 1 MiB; the read is aborted past it.
- Timeout 60 s by default, configurable 1 to 300 s.
- The token, any `Bearer ...` value and cookie values are removed from error messages and from returned items.
- `Dry Run` returns the request that would be made, with the token shown as `[redacted]`, and sends nothing.

## How it is mounted

The compose file mounts this folder read-only at `/opt/noevia-n8n-nodes` in the n8n container and sets `N8N_CUSTOM_EXTENSIONS=/opt/noevia-n8n-nodes`. n8n 2.x loads the plain `.js` node and credential listed under `"n8n"` in `package.json`. Restart n8n after changing the folder. Run the tests with `node --test` in this folder (offline; they use a local stand-in server on loopback).

## Credential

Create a "Noevia API" credential in n8n:

- Base URL: `http://web:8021` (the in-compose web service). Use the app server address if n8n runs elsewhere.
- Token: a Noevia **service token** (`nvs_...`), made by an administrator as described below.

### Creating the token

The node uses a dedicated, revocable service token that can do exactly three things and nothing else. It is
not a device token and not a sign-in: it cannot reach the admin area, the Diary, settings, projects, files,
sign-in devices, providers or anything else.

An administrator makes it from a signed-in browser session (the route refuses a device token, a service
token and any other credential). In the Noevia web app, open the browser console on your Noevia address and
run (or use any HTTP client that sends your session cookie and the `X-CSRF-Token` header):

```js
await (await fetch('/api/admin/service-tokens', {
  method: 'POST',
  headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': document.cookie.match(/cowork_csrf=([^;]+)/)[1] },
  body: JSON.stringify({ label: 'n8n', scopes: ['chat', 'agent', 'brain_read'], days: 90 }),
})).json()
```

The answer has the token **once**: copy `token` into the n8n credential and nowhere else. It is never shown
again and never appears in a list or a log.

| Scope | Allows | Used by |
| --- | --- | --- |
| `chat` | `POST /api/chat` | Chat → Send Message |
| `agent` | `POST /api/agents/runs` | Agent → Run Task |
| `brain_read` | `GET /api/brain/pages/<name>` | Brain → Read Page |
| `inference` | nothing yet (reserved for a future model gateway) | not this node |

The node needs `chat`, `agent` and `brain_read`. A token with fewer scopes works for the operations it holds
and gets a plain `403` for the others. Everything outside the scopes is refused with the same `403`, whatever
the route. A chat turn made with the token can never open a Diary space.

- **Limits.** At most 5 service tokens per account; `label` is 1 to 32 characters of `a-z`, `0-9` and `-`; `days` is at most 90 (the default), or `"never"` for a non-expiring administrator token.
- **List.** `GET /api/admin/service-tokens` shows `id`, `label`, `scopes`, `createdAt`, `lastUsedAt`, `expiresAt` (`null` for non-expiring tokens), and `never` (never the token).
- **Revoke.** `DELETE /api/admin/service-tokens/<id>` (same session and CSRF header). The very next call with the token is `401`.
- **Rotate day-based tokens before expiry.** Make a new token (a different label, or revoke the old one first), put it in the n8n credential, then revoke the old one. A token past its expiry answers `401`; a `"never"` token stays active until revoked.
- Calls made with the token count against the account that made it.

## Not covered

- Scopes beyond the three above; the `inference` scope is reserved.
- Chat history, attachments, file upload, tool approvals, stopping a turn, and streaming partial text into n8n (the node waits for the whole reply).
- Agent kinds other than the daily brief, polling a run, cancelling or archiving a run.
- Writing brain pages, searching the brain, listing pages.
- Redirects, proxies, custom CA settings and client certificates.
- A credential "Test" button.
- Webhook triggers (Noevia calling n8n).

## Requirements and known gaps (read before enabling)

- The service token is honoured whether or not the server switch **nativeClientAuth** is on (it only governs ordinary device tokens).
- **Agent → Run task** needs the agents feed on the server (`NOEVIA_AGENTS_FEED=1`) and the account allowed by the administrator; otherwise the call is not answered by the server (it is refused with a 5xx or 401).
- Agent → Run task supports only the daily brief, the one kind the server accepts.
