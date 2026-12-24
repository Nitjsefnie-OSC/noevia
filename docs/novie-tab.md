# The Agents tab as a chat with Novie

For one account, the Agents tab is a plain chat with Novie. Off by default. With the switch off the
tab is the same as before, and for every other account the addresses below answer like ones that
don't exist and `GET /api/features` doesn't mention them.

## How it goes

Browser → Noevia's web server → `ssh` → her door → Novie, over the home network.

- The app holds **no key of hers**. Its SSH key can only say one request to a small program on her
  side, the door. The door decides what is allowed, checks the passkey itself, and answers in a fixed
  list of events. Format and examples: `rs/contracts/novie-door/examples.v1.json`.
- `ssh` gets fixed arguments: no command, no forwarding, no agent, no settings of the machine, one
  pinned host key. A message is never an argument; it goes in on stdin.
- One account, named in the settings, as an administrator, in a browser session, with the same origin
  and CSRF checks as everywhere else.
- Unlocking takes a passkey touch and lasts 12 hours in that browser. The unlock is an `HttpOnly`,
  `Secure`, `SameSite=Strict` cookie for `/api/novie-tab` and the sign-out only, tied to the session
  it was made in. Signing out gives it back to the door.
- The same passkey signs in to the app, so his touch never signs the door's own bytes: a door that is no
  longer hers could otherwise send the app's sign-in challenge. The app's server gives the browser
  `SHA-256(label, one zero byte, the door's 32 bytes)`, picks the label from what was pressed, and builds
  the browser's options itself from five known fields. The site (`rpId`) is the app's own; if the door's
  differs, nothing is asked. After a change of the web address the door's setting has to follow.
- "Allow once" takes a touch of its own, made for that one question. "Deny" and Stop take none and
  also work when the 12 hours are over.

## Routes (`rs/bins/noevia-server/src/novie_tab.rs`)

| Route under `/api/novie-tab` | Does |
|---|---|
| `GET /status`, `GET /history?limit=&before=` | How she is and what runs; what was said |
| `GET /days?zone=` | The days that have messages in that time zone, each with the `before` of its page of history |
| `POST /unlock` | `begin`, `answer`, `lock` |
| `POST /send` | His message; the answer is an event stream like the ordinary chat's |
| `POST /stop_all` | Everything of hers, also her other chats: how many ran, and `left`, what still goes on and where. Only an empty `left` means that everything has stopped |
| `POST /stop`, `POST /approval` | Stop; `deny`, or `begin` and `answer` for `once` |

A field that is not in the format is refused before the door is asked. Refusals carry a code and
nothing else: `{"event":"error","code":"away","retry_after":null}`. `lost` means that the line broke
or never came up, `update` that the door speaks a newer version.

## When the browser leaves

The answer is read to its end by a task of its own, whether or not a page still listens. A page that
comes back asks `status`, shows a waiting question again, and fetches `history` once nothing runs any
more. The app keeps no copy of an answer to hand out. If the app itself restarts, she goes on too; the
door reads her answer to the end.

A message whose fate is unknown goes back into the box under the same `message_id`, so sending it
again can never say it twice.

## Writing while she answers

He can go on writing; what he sends leaves at once. Her service takes the messages of this chat one after the
other and never two together. Her door takes five at once: the one she is at and four that wait.

- The messages leave the page one by one, each after the one before has arrived, so they can't change places.
  When one is refused, its words and those that would have followed are back in the box.
- What waits is shown below her answer in its order. "Take back" stops its run: she never reads it, and the
  words are in the box again. Sent again they are a new message, because the door remembers the number of the
  old one. If she had begun on it in that very moment, the message stays.
- A message that may not have arrived when the network went is sent once more under the same number. The door
  says a number twice only as "already sent", with its run.
- A page that is opened later, or on another device, gets what waits from `status`: `waiting` with the run, the
  number, his own words and why (`behind`, `asleep`, `kept`). What she keeps over a restart can't be taken back. Of a
  very long message the door gives only the beginning; the page says so and doesn't offer to take it back. An older
  door has no such list; then the page says how many wait.

## Files and pictures

`POST /file` takes one file as raw bytes. What it is called, how long it is and its SHA-256 stand in the header
`x-novie-file` (`name=&size=&sha256=`), not in the address, because addresses end up in logs. The server passes it
to her door in pieces of 256 KB, waits for the door's word after each, and keeps none of it, on no disk and not in
memory as a whole. A transfer that broke off goes on where the door says. At most 25 MB a file and 10 files a message;
`POST /send` names them in `files`.

`GET /picture?picture=` answers a picture of this chat by the id from `shown`. What it is, its first bytes say (PNG,
JPEG, WebP, GIF); anything else is refused. Opened by itself it runs and loads nothing.

The page turns HEIC photos into JPEG where the browser can read them (Safari can) and says so where it can't. With a
door from before this there is no plus, and the page says that there was a picture.

## When an answer fails, and what she is doing

`reply` with `result` `failed` carries a `code`:

| `code` | The page |
|---|---|
| `kept` | She has the message and answers later. The page never offers to send it again, keeps it in its place and looks every 30 seconds, for an hour, until her answer is in the history |
| `away` | The line to her broke; she may have it. The page looks into the history first, then for about four minutes. Only after that it says that he can ask again |
| `limit` | She stopped at her step limit and `text` is her own summary. Shown as her answer; no offer to send again |
| `model`, `too_long`, `door`, `failed` | Says what happened, and that he can ask again |

A code this version doesn't know, or none (an older door), counts as `failed`. `asleep` in the middle of an
answer says that she goes on when she wakes.

`step` events say what she is doing. The server passes on `step`, `kind`, `title`, `detail`, `since` and
`state` and nothing else: `kind` from a closed list (an unknown one becomes `tool`), `title` and `detail` as
one plain line of at most 40 and 60 characters without invisible signs. A step that can't be read is left out
and the answer goes on. `status` and `history` have no steps, and the log has none. The page does not show
them yet.

## What is kept

Nothing of what is said: no database, chat list, title, search index, notification or export. Every
answer is `no-store`. A log line is `[novie-tab]`, the kind of request, one word for how it went, and
milliseconds. In the browser the chat lives in the page's memory; the one thing stored is that the
note about the passkey was read. A sign-out, a session that is gone or another account in the browser
empties it, and an answer that still runs is no longer read by that page.

The text travels to the browser the same way as the rest of the app, so through your proxy or tunnel
if you use one.

## Turning it on

| Setting of `web` | Value |
|---|---|
| `NOEVIA_NOVIE_TAB` | `1`. Unset, empty or `0` is off |
| `NOEVIA_NOVIE_TAB_ACCOUNT` | The account's id |
| `NOEVIA_NOVIE_TAB_DOOR` | `<user>@<private address>:<port>`; a name or a public address is refused |
| `NOEVIA_NOVIE_TAB_KEY_FILE` | The private key in the container, for example `/run/novie-door/key` |
| `NOEVIA_NOVIE_TAB_HOST_KEY_FILE` | A file with one line: `novie-door ssh-ed25519 <host key>` |

The key belongs to the app's user (`10001`) with mode `0400`; the host key file must not be writable
by others. Mount both read-only:

```yaml
    volumes:
      - <folder on the server>:/run/novie-door:ro
```

On her side the key's line in `authorized_keys` starts with `restrict,command="<the door>"` and
`from="<the server>"`. With the switch on and a setting missing or malformed, the web server doesn't
start and names the setting. To turn it off, set `NOEVIA_NOVIE_TAB=0` and recreate `web`; removing the
line in `authorized_keys` cuts it at once.

## Tests

`rs/contracts/novie-door/made-up-door.cjs` is a made-up door with a made-up Novie behind it. The Rust
tests (`tests/suite_2/novie_tab.rs`) find it in place of `ssh`, and the stub server uses it for the
browser check (`web/qa/v2-novie-tab.cjs`). It connects to nothing.
