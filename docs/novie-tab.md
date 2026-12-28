# The talk with Novie

## Noevia opens on her

`novieTab` in `GET /api/features` decides everything (`web/src/v2/shell/novie-home.ts`): with it, Noevia
opens on `#/agents`, the phone's bar is Diary, Chat, Novie, Code, Settings, and her menu holds only what
is hers plus one row for the old tasks. Without it nothing changes. What the browser remembers only keeps
places free until the server has answered. A question that failed is no answer: nothing is
remembered, and it is asked again.

**Unlocking.** "Noevia asks for your finger or face once when you open it, to unlock Novie. If it asks any
other time and you didn’t just press something, press Deny." The page asks by itself only right after it
was loaded, in view and with the focus, when her door said "not unlocked" and no question of hers waits.
After a No nothing asks by itself for an hour (a note in the browser). Otherwise there is the button.
`UNLOCK_ASKS` in `web/src/v2/data/novie-tab.ts` turns it off (`press`). "Allow once" always needs a press.

# The tab as a chat with her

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
  it was made in. Signing out gives it back to the door. Only locking and signing out take the cookie away;
  one her door no longer knows opens nothing and stays until the next unlock or its twelve hours are over.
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
| `GET /status`, `GET /history?limit=&before=` | How she is and what runs, and in `doing` what she is up to while she isn't here; what was said |
| `POST /unlock` | `begin`, `answer`, `lock` |
| `POST /send` | His message; the answer is an event stream like the ordinary chat's |
| `POST /stop`, `POST /approval` | Stop; `deny`, or `begin` and `answer` for `once` |
| `POST /seen` | He has seen what she wrote first, up to this `mark` |
| `POST /key` | A further device: `can`, `make`, `ask`, `wait`, `drop` on the new one, `begin`, `answer`, `refuse`, `noted` on one that opens her |

A field that is not in the format is refused before the door is asked. Refusals carry a code and
nothing else: `{"event":"error","code":"away","retry_after":null}`. `lost` means that the line broke
or never came up, `update` that the door speaks a newer version.

## A further device

Her door has its own list of the passkeys that open her. The passkeys he signs in to Noevia with are not on it. A device whose
passkey isn't there is added by one that opens her already: no password, no code that opens anything by itself, and without such a
device the only way is her machine.

1. **The new device** is signed in as him and not unlocked. On the lock screen, after unlocking came to nothing, stands "Add this
   device" below "Use my phone". `make` gives a challenge of this server (once, five minutes, for this session only), the browser makes
   a passkey, and `ask` brings it back. The server checks it with the code of Noevia's own passkeys (challenge, origin, site, the
   person was checked) and hands her door the id and the public key that **it** read from the registration. A public key that a page
   names is refused. The answer holds six digits; no other answer does. The page shows them with the time left, and asks `wait`
   every two seconds while it is in view.
2. **A device that opens her** finds the request in `status` (`keys.asking`: what the device calls itself, since when, until when) and
   shows a card above the talk: which key he is adding, only with that device in his hand, and that unlocking her never asks for a
   number, so whoever only wants to unlock presses "No, that isn't me". He types the number; the page never has it, so nothing can fill it in. `begin` with the number gives
   the challenge for one touch with a label of its own (`noevia/agents-door/add-key/v1`), `answer` brings the touch. Her door binds
   it to this one request and its key, counts wrong numbers (`wrong_number` with `left`) and locks adding after three (`too_many`
   with `retry_after`). "No, that isn't me" is one press.
3. The new device hears `added` and unlocks with its own passkey.

The new passkey gets a random `user.id` each time, because an authenticator replaces the one it has for the same `user.id`: his
sign-in passkey stays. It is not stored here and signs nobody in to Noevia. A passkey made for a request that then came to nothing
stays in that device's passkey list and opens nothing.

`keys.list` in `status` names everything that opens her: what the device called itself and the day, or neither for a key set by hand
on her machine. While one isn't `noted`, every device that is unlocked says "A new key was added to her door". The whole list is
behind "What opens her" in her menu. Keys are removed on her machine, never from here.

An older door has no `keys`, and answers `can` with no: then none of this is offered. The names come from a device that wasn't let in
yet, so they are one plain line of at most 40 characters, with hidden signs taken out or shown. The log has `key`, one word and the
milliseconds, and nothing for a `wait` that still waits.

## What she is doing elsewhere

`doing` is asked for every few seconds while her page is in view. `words` are her own, `step` comes from a closed list without
her Diary, `thread` is the name of his chat with her. The app passes on only what belongs to the kind, whatever the door says:
place and thread only for `elsewhere`, for `own` nothing but her words, the time and a step she allows, for `here` and `night`
nothing. An older door leaves fields out; then the page says less. It draws all of it as plain text.

## She writes first

She can put a message into the open chat that answers nothing he wrote. In the history it is an ordinary message with `"began":true`.
`status` names the newest one in `began`: its id, its time, a `mark` that says which is newer, and whether he has seen it. Never its
words. `null` means that there is none; a door that is older, or can't say just now, leaves the field out, and the page keeps what it knew.

The page fetches it with the next look at her (on her own page within seconds; on another page of the app every minute while it is in view, and
at once when he comes back to it) and shows a dot beside it and on her sign in the menus. The dot goes when the message was
really in view, from its beginning to its end, by the rule of every question (`web/src/v2/components/use-seen.ts`): never on a hidden page,
never while it is locked, never under a box or a menu. Then `POST /seen` tells her door, which keeps it for all his devices. With several,
it goes up to the last one before the first that he hasn't seen. What doesn't arrive is told with the next look. Her door names only the
newest one, so when there are more the page asks how far he has seen, by telling the very first moment (`0000000000001`), which changes nothing. A message of his counts as
well. Nothing of it is stored in the browser.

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
- While she is at something, the button says "Send when Novie is done". What waits stands above the box in its order,
  with a line that says what Stop does: it ends only her answer, then she reads the next one. "Change" and "Take back"
  both stop the run of a message that waits, so she never reads it. "Change" puts the words into the box; after
  "Take back" one press still does. Sent again they are a new message, because the door remembers the number of the
  old one. If she had begun on it in that very moment, the message stays.
- A message that may not have arrived when the network went is sent once more under the same number. The door
  says a number twice only as "already sent", with its run.
- A page that is opened later, or on another device, gets what waits from `status`: `waiting` with the run, the
  number, his own words and why (`behind`, `asleep`, `kept`). What she keeps over a restart can't be taken back. Of a
  very long message the door gives only the beginning; the page says so and doesn't offer to take it back. An older
  door has no such list; then the page says how many wait.

## Earlier messages, and his place

"Show earlier messages" puts them above; what he reads stays exactly where it is, also when a picture or a long text above it
is ready late (`lib/held-place.ts`, the same in every browser). Coming back to the app joins the newest page of the history to
what is there: what he has loaded stays. If more has been said than one page holds, up to four pages between are fetched; if
that doesn't reach, only the newest messages are shown, with the way to earlier ones, never a hole that looks like none. Her door forgets the way to
earlier messages when it starts again; the page then looks for it from the newest one, and the button stays.

## Telling her something in the middle of an answer

`POST /send` with `"while":"steer"` and the `run` of the answer she is giving is a hint for that answer, not a message of
its own. She reads it after the step she is at; nothing is broken off. Its line says what became of it:

| Event | The page |
|---|---|
| `added`, `at` `step` or `thought` | It stands in the talk: she reads it at the next step, or she is in one long thought and it waits for the next step or the end |
| `read` | She has read it. It stands before the answer it went into. Stopped in the middle of a step, she has it but hasn't gone on: it stands behind the stopped answer, and the page says that she has it for his next message |
| `queued` | That answer was over before she read it. Her door has sent it as the next message, once; the line goes on with its answer |
| `error` `not_read` | She was stopped before she read it. The words are back in the box |

Any other refusal puts the words back into the box too. When the line breaks, the page looks into `added`, `waiting` and the
history; until then the words stay in sight. A hint can't be taken back by itself, because it belongs to her whole answer.
A hint has at most 4 KB, because `added` tells other devices no more than that: over it there is no "Tell Novie now", the page
says so while he writes, and it can wait as a message. One that something else has sent and that is known only in part says so.
`steer` in `status` says whether her door can do this. Without it there is no "Tell Novie now"; what he sends waits.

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
milliseconds. In the browser the chat lives in the page's memory; what is stored is that the note about
the passkey was read, when unlocking last came to nothing, and his own words that she doesn't have, for this account alone:

- a hint in the middle of an answer (`noevia.v2.novieTab.hints`), because her door holds that in its memory only. It goes as
  soon as she has read it, it has become a message of its own, or it is back in the box;
- his draft (`noevia.v2.novieTab.draft:` and the tab's name): what stands in her box, and a message that may not have arrived
  yet, with its number, so that it can't be said twice. A message that came back keeps its number for as long as it stands in the
  box. The draft goes as soon as she has it and a day after he last wrote. A locked page says nothing about it. When the browser
  has no room, or the draft is longer than 400,000 letters, nothing is written down, and no older draft stays in its place.
  Each of his tabs has a draft of its own and never touches another's. When a tab is gone, the next new one takes over what it
  left, into an empty box only; which tabs are still there, the browser's locks say. Without them, one tab is assumed.

Both go with a sign-out. A sign-out, a session that is gone or another account in the browser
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

## Speaking

Off by default, and only for the same account in its open chat. A microphone stands in the box while the box is empty. One press listens, the next one stops; what
was said comes back as text **in the box**, where it can be changed. Nothing is sent by itself.

- **Sound.** The page makes plain samples itself (16 kHz, one channel, 16 bit, no header; `web/src/v2/lib/plain-sound.ts`), two minutes at most, so no program on
  a server ever has to decode a sound format that came from a browser. The browser's own speech recognition is never used: it can send the sound to its maker.
- **The way.** `POST /api/novie-tab/hear` with the samples as the body. The server asks her door whether the chat is still open, then starts one `ssh` with the same
  fixed arguments as for her door, but with **a key, a user and a pinned host key of its own**: one JSON line, the sound, one JSON line back. The format is that of the
  listening service (`integrations/dictation/README.md` in the novie repository).
- **The microphone** opens with a press only. It is let go with the second press, after two minutes, when the page is hidden, with Cancel, at a lock, a sign-out, or
  when the page is left. The last four throw away what was heard. All of them work from the first moment, also while the browser still asks or the sound file loads:
  whatever is open by then is shut before the page says "off", and a "yes" that comes too late shuts it again at once. Words that come after a sign-out are dropped by the server and by the page.
- **The header.** Every answer of the app carries `Permissions-Policy: microphone=()`. Only the app's own page, for that one account and with this switch on, gets
  `microphone=(self)`. After signing in on a page that was loaded before, it takes one reload; the page says so.
- **What is kept.** Nothing: no sound, no text, no length of a text, in no file, storage or log. A log line is `[novie-tab] hear`, one word for how it went, and
  milliseconds.

| Setting of `web` | Value |
|---|---|
| `NOEVIA_NOVIE_HEAR` | `1`. Unset, empty or `0` is off. Needs `NOEVIA_NOVIE_TAB=1` |
| `NOEVIA_NOVIE_HEAR_AT` | `<user>@<private address>:<port>` of the listening service; not the user of her door |
| `NOEVIA_NOVIE_HEAR_KEY_FILE` | Its private key, for example `/run/novie-hear/key`; not the key of her door |
| `NOEVIA_NOVIE_HEAR_HOST_KEY_FILE` | A file with one line: `novie-hear ssh-ed25519 <host key>` |

Codes when there is no text: `too_long`, `bad_request`, `busy`, `no_room`, `broken`, and `lost` when the service isn't there, breaks off, doesn't answer in time (20
seconds after nine quiet minutes, otherwise 10) or says something this version doesn't know.

His sound has 130 seconds to arrive. After that it is dropped, so a phone that lost its network doesn't keep the one place.

Under the account's Diary lock he can still speak: like her door, the listening service is one private address with a pinned host key.

## Tests

`rs/contracts/novie-door/made-up-door.cjs` is a made-up door with a made-up Novie behind it. The Rust
tests (`tests/suite_2/novie_tab.rs`) find it in place of `ssh`, and the stub server uses it for the
browser checks (`web/qa/v2-novie-tab.cjs`; `v2-novie-add-device.cjs` with two browsers). It connects to nothing. `rs/contracts/novie-hear/made-up-ear.cjs` is the same for the listening service.
