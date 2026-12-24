# Connect the Hermes iOS app

The Hermes Agent phone app can use the Hermes workspace of a Noevia server. It talks to Noevia
only; Noevia talks to Hermes. No Hermes port is opened to anything.

```
app → https://<your Noevia address>/app/hermes → Noevia → Hermes → Noevia's model gateway
```

You need: an administrator account, and the Hermes workspace switched on
(`NOEVIA_WORKSPACE_HERMES_UPSTREAM`, with `NOEVIA_WORKSPACE_HERMES_TOKEN_FILE`).

## Connect

1. In Noevia: **Settings → Devices → Hermes phone app → Create app token** (on a phone-sized screen:
   **Settings → Accounts & AI**). Copy the token; it is shown once.
2. In the app:
   - **Gateway**: `https://<your Noevia address>/app/hermes` (the same card shows it). Keep the
     `/app/hermes` part.
   - **Sign In**: **Token**, and paste the token as the session token.
   - **Trust Self-Signed**: only if your Noevia address uses a certificate you made yourself.

If your version of the app cannot take a session token, add it under **Custom Headers** instead:
`X-Noevia-Proxy-Token: <token>`.

Do **not** use **Browser** sign-in. The app's browser sign-in is not supported behind Noevia.

## What the token can do

The chat and the rest of Hermes's web API: sessions, files, whatever Hermes's tools are allowed to
run. Treat it like a password. It does **not** open Hermes's host terminal, voice streams, relay or
plugin sockets, or the browser-window handoff: Noevia refuses those for a token (see below), even
though Hermes would allow them for the credential Noevia adds. Your signed-in browser keeps full
access. And it opens `/app/hermes/` and nothing else in Noevia: no chat, no Diary, no settings, no
model gateway, no n8n.

It never expires unless you choose a number of days (30 at most) when you make it. **Never expires** in the
token's row changes that later, without a new token. It counts toward the six service tokens an account may hold.

## Revoke

**Settings → Devices → Hermes phone app → Revoke** (or the same token under *Service tokens*).
New requests are refused at once. Connections already open close within a minute
(`NOEVIA_WORKSPACE_HERMES_WS_RECHECK_MS`).

## What a stranger can learn

The app asks `/app/hermes/api/status` how to sign in before it has a token. While at least one app
token exists, Noevia answers that one address without sign-in, saying only that no sign-in page is
in the way: nothing about Hermes. With no app token, it answers `unauthorized` like the rest of
`/app/hermes/`. Signed in with the token, the app also gets Hermes's version, release date, whether its gateway
is running, its gateway state, and the active agent count (`active_agents`, a non-negative integer;
defaults to `0` if omitted upstream, dropped if malformed).

## For client authors

| Where | Carrier |
|---|---|
| HTTP | `X-Hermes-Session-Token`, `Authorization: Bearer`, or `X-Noevia-Proxy-Token` |
| WebSocket (`/api/ws`) | any of those (**preferred**), or `?token=` |

Prefer a header. A token in an address (`?token=`) can be written to access logs by anything in
front of Noevia (a reverse proxy, a tunnel, a CDN); a header is not. Noevia itself never logs it.

The desktop app (Electron) opens its chat socket from a `file://` page, so its handshake carries
`Origin: file://`; that one request, a token holder's WebSocket handshake to `/api/ws`, is accepted.
Any other `Origin` (a web site, another file address, `null`) is refused with `403`, and the same
`Origin` on any other request is refused too. The token is still checked, throttled and revocable.

Noevia removes the token before the request reaches Hermes and puts Hermes's own in its place, always
in a header. For each chat connection it asks Hermes for a one-use ticket, so neither token is written
in an address Hermes could log; if Hermes gives none within ten seconds, the connection is answered
`502`. A token may upgrade `/api/ws` and nothing else, and may ask Hermes for a ticket only with
`POST /api/webapp/socket-ticket?socket=gateway` (optionally `&profile=`, no body): any other ticket
or socket is answered `403` and Hermes is not asked. So is a request whose path has any `%` in it
(`/w%65bapp` means `/webapp` to Hermes): a token's paths are plain; a `%` in the query is fine. A
request with a token needs no `Origin`;
one that names another site is refused. After ten bad tokens from one address within a minute, every
token from that address is answered `429` until the minute ends.

## If it does not connect

- *"A sign-in page guards this address"*: create an app token first; the status address answers only
  while one exists. Check the Gateway ends in `/app/hermes`.
- *`diary_tainted_external_refused`*: this app's own key has the Diary lock, or the whole account has it (Settings shows
  which). A lock on another key does not stop the app.
- *"Hermes did not accept that session token"*: the token was revoked, has expired, or was pasted
  incompletely. Create a new one.
