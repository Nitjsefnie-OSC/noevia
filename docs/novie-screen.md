# Novie's computer: watching and taking over

One account can watch the screen of the computer Novie works on, live, inside Noevia: **Agents >
Novie's computer**. Off by default. With the switch for watching alone,
nothing on the page can click, type or paste there. [Taking over](#taking-over) is a second switch
and needs a small program on that computer.

## How watching goes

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

## Taking over

**Take over** asks for the person's passkey, then their touches and keys work on her computer. **Give
back** ends it, and so does the computer itself:

| | |
|---|---|
| The line is gone (tab closed, network lost) | at once |
| The page stops saying that it is there (phone asleep) | after 15 seconds |
| No touch and no key | after 5 minutes, with a warning 30 seconds before |
| The same person takes over on another device | at once |
| However busy | after an hour |

What still holds, whatever happens to the web server:

- The web server has no password or key for this. A program on her computer, the **hand**
  (`rs/bins/novie-hand`), makes the challenge, checks the passkey against its own list and keeps the
  time (`rs/crates/screen-hand`). Its times can be set shorter, not longer.
- What the passkey signs is good for taking over and for nothing else: a hash of the hand's bytes
  under a name of its own, made by the web server and checked by the hand.
- The VNC server keeps refusing all input. The hand moves the pointer and presses keys on the screen
  itself (XTEST).
- Every end lets go of all keys and buttons before the page hears of it.
- While the account's Diary lock is on, taking over is closed, and a lock that comes on in the middle
  ends it before the next key. Watching goes on.
- Nothing typed is stored or logged, on either side.
- Novie's own mouse and keyboard keep working. `/run/novie-hand/state` says who has it (`novie`, or
  `person` and since when), so that her tools can know.

What it can't prevent: whoever controls the web server *while* somebody has the computer can use it
like them until it goes back, and can read what they type. Programs on that desktop can read it too,
as on any X11 screen.

### On her computer

`cargo build --release -p novie-hand`, one file, no other packages. It runs as the user who owns the
screen, with `DISPLAY` and `XAUTHORITY` set:

- `novie-hand settings.json` runs it, `novie-hand check settings.json` only tries the settings.
- `novie-hand let-go settings.json` releases everything; put it into systemd's `ExecStopPost`.

```json
{
  "listen": "0.0.0.0:5902",
  "cert": "/etc/novie-screen/cert.pem", "key": "/etc/novie-screen/key.pem",
  "state": "/run/novie-hand/state",
  "rpId": "noevia.example.com", "origins": ["https://noevia.example.com"],
  "passkeys": [{ "name": "Phone", "id": "<base64url>", "publicKey": "<hex>", "counter": 0 }]
}
```

The certificate is the screen's, so the app needs no second fingerprint. Let only the web server's
address reach the port (`IPAddressDeny=any`, `IPAddressAllow=` in the unit). `id`, `publicKey` and
`counter` are the columns of the app's `passkeys` table; copy them by hand and let the person
recognise their devices. A passkey removed in Noevia has to be removed here, too.

On the web server, `NOEVIA_NOVIE_SCREEN_HAND_PORT` is the port. Empty: watching only, no button.

### Trying it

The rules: `cargo test -p screen-hand -p novie-hand`. With a real screen nobody uses:
`NOVIE_HAND_DISPLAY=:77 cargo test -p novie-hand --test screen -- --ignored`.
