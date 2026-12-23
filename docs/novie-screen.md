# Watching Novie's computer

One account can watch the screen of the computer Novie works on, live, inside Noevia: **Agents >
Novie's computer**, or **More** on a phone. Watching only: nothing on the page can click, type or
paste there. Off by default.

## How it goes

Browser → Noevia's web server → the computer, over the home network. No new service or container,
nothing to install on the phone, no port of that computer open to the internet.

- The web server is the only viewer the computer sees. It writes only its own five fixed messages
  (`rs/crates/screen-view/src/ask.rs`): picture format, encodings, the whole screen, what changed,
  one pixel as a sign of life. What a page sends is counted off and dropped.
- The connection to the computer is VNC inside TLS. One certificate is accepted, by its
  fingerprint; there is no unencrypted fallback. The expiry date is not looked at.
- Only the account named in the settings, as an administrator, in a browser session, from one of the
  app's own addresses (`PUBLIC_ORIGIN`, `ADDITIONAL_TRUSTED_ORIGINS`). For everybody else the address
  answers like one that doesn't exist, and `GET /api/features` doesn't mention it.
- Asked again every minute while open, an hour at most (the page reconnects), three views at once.
- The picture isn't stored or logged. Log lines say `opened`, or `closed` with one word and the
  seconds. It reaches the browser the same way as the rest of the app, so through your proxy or
  tunnel if you use one.

## The computer's side

A VNC server that offers RFB 3.8 with `X509Vnc`, for example TigerVNC:

```
-SecurityTypes X509Vnc -X509Cert cert.pem -X509Key key.pem -PasswordFile passwd -AlwaysShared
-AcceptKeyEvents=0 -AcceptPointerEvents=0 -AcceptCutText=0 -SendCutText=0 -AcceptSetDesktopSize=0
```

Give Noevia the **view-only** password (in TigerVNC's file, the second one), exactly eight
characters. Let only the web server's address reach the port.

## Turning it on

| Setting of `web` | Value |
|---|---|
| `NOEVIA_NOVIE_SCREEN` | `1`. Unset, empty or `0` is off |
| `NOEVIA_NOVIE_SCREEN_ACCOUNT` | The account's id |
| `NOEVIA_NOVIE_SCREEN_TARGET` | `<private address>:<port>`; a name or a public address is refused |
| `NOEVIA_NOVIE_SCREEN_CERT_SHA256` | `openssl x509 -in cert.pem -outform der \| sha256sum` |
| `NOEVIA_NOVIE_SCREEN_PASSWORD_FILE` | Path in the container, for example `/run/novie-screen/password` |

The password file holds the eight characters and nothing else, belongs to the app's user (`10001`)
with mode `0400`, and is mounted read-only:

```yaml
    volumes:
      - <folder on the server>:/run/novie-screen:ro
```

With the switch on and a setting missing or malformed, the web server doesn't start and names the
setting. To turn it off, set `NOEVIA_NOVIE_SCREEN=0` and recreate `web`; stopping the VNC server
also ends every view at once.

If the picture is missing, the page says which of these it is: the computer doesn't answer, it didn't
accept the password or certificate, or three views are open already. It tries again by itself.
