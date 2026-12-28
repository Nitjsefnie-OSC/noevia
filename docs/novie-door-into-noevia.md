# Novie's door into Noevia

Novie, the assistant on her own machine, may read the projects of one account with a command in her terminal
(`noevia projects`, `noevia read …`). Off by default. This is step 1: **reading only**. Nothing here writes a project, a
chat or a document, and no card can be answered here.

The code: `rs/bins/noevia-server/src/novie_door.rs` (listener, key, signature, switch), `novie_door/pieces.rs` (the list of
addresses), `rs/crates/server-projects/src/door_read.rs` (what is read, and who wrote it) and `door_files.rs` (what is kept).

## What she can read, and what not

| Yes | No |
|---|---|
| all projects of the one account: name, goal, instructions, memory, documents, chats | another account, and the app's own hidden projects |
| code tasks: state, the task, what its model said, changes, the open question | starting, answering or stopping one |
| what waits for a yes: in code tasks, and the tool's name in a project's chats | chats outside projects, goals |
| chats that used the Diary, while the owner's Diary switch for her is on | the same chats while it is off: listed without a title, not readable |
| | the Diary itself, in any way; copies of files out of the Diary's folder; deleted chats; chats with "don't record" (they are stored nowhere) |

There is no search. A chat that used the Diary never has its title in a list, also not while the Diary switch is on: the title
can be Diary text. Reading such a chat counts as a Diary read: before its text leaves, her model key gets the same lock, and
the Diary's log the same kind of line, as when she reads a day. If either fails, nothing leaves. A chat with nothing stored to
look at counts as one that used the Diary.

Of a very long chat she reads what its transcript holds, not the oldest messages that moved to its archive.

Known limit: a document, a memory line or a code task into which somebody copied Diary text by hand isn't marked anywhere, so it
is read like any other.

## Who wrote it

Every piece says `by`: `him`, `novie`, `assistant` or `foreign`. What isn't known for sure is `foreign`.

| Piece | `by` | Because |
|---|---|---|
| a project's name, goal, instructions, memory lines | `him` | only his signed-in pages write them (a test fails when another writer is added) |
| a chat message with the role `user` | `him` | only his signed-in clients save it |
| the same in an imported chat, or while the list of imports can't be read | `foreign` | an import is a file |
| a chat message with the role `assistant` | `assistant` | a model's reply |
| a tool's answer, a message without a role | `foreign` | |
| a chat's title | `foreign` | typed or made by a model; which isn't stored |
| a document | `foreign` | upload, synced file, saved page or a model's text; which isn't stored |
| a code task, its changes, its questions | `foreign` | they quote files and commands |
| what a code task's model said | `assistant` | |

Two exceptions are known: an import of conversations creates missing projects with the names in the file, and those names count
as `him`; chats imported before the list of imports existed aren't on it, so their user messages do too. Nothing is `novie`
yet, because she can't write.

## Who gets in

The door is a listener of its own, with TLS. The public listener doesn't know its addresses. A request needs all of this, in
this order: it comes from the one allowed address (others get no byte); no header of a proxy or tunnel; a `workspace:novie`
service token of the one account; a signature by the key on her machine; a time at most 60 seconds off; a number never used
before (those of answered requests are kept on disk, so also after a restart); the switch on.

- **The token** has `workspace:novie` as its only scope. Only a command on the server makes it (below), no page and no route,
  for the one account and one at a time. It opens no other address, and no other key opens this list. A cookie beside it
  changes nothing.
- **The signature** is Ed25519 over six lines joined by `\n`, with none at the end: `noevia-novie-1`, the method, the address as
  sent, the SHA-256 of the body in hex, the time (seconds), the number (32 hex digits). Headers: `X-Novie-Time`,
  `X-Novie-Nonce`, `X-Novie-Signature` (base64).
- **The public half of her key comes from a file, not from the page:** a stolen browser session could otherwise put in a key of
  its own. A new key means a new file and a restart.
- **A key with the Diary lock** is refused by the front gate everywhere. This list is the one exception, and it stands here,
  not in the gate's list: the listener never passes that gate. It may be, because the list only reads what is stored and
  makes no request of its own.

## The answers

`GET /api/novie/v1/…`: `projects`, `projects/{id}`, `projects/{id}/items/{item}`, `code`, `code/{id}`, `waiting`. Every
answer is `{"pieces": [{"id", "kind", "by", "title", "text", "at", "state", "size"}], "next": "<cursor>" or null}`; a field that
isn't known is left out. The next page is the same address with `?after=<cursor>`. At most 200 pieces and 1 MiB of text come at
once; a longer text goes on under the same id.

A no is `{"error": "<word>"}`: `key` (401), `signature`, `late`, `twice`, `off`, `diary_off` (403), `missing` (404, also for
another account's id), `slow` (429, with `until`), `unavailable` (503). Limits: 120 requests a minute, 8 connections, 30 requests
a minute without a good key, signature or time, 300 of any kind. Two are read at a time; whoever waits longer than 5 seconds
gets `slow`. A document over 16 MiB or a stored chat over 32 MiB is read alone, while nobody else
reads, and comes whole, page by page. Only a document over 64 MiB, which Noevia reads for nobody, comes without text, with the
state `too_long`. If there is no text in what she reads, or on that page of it, a piece has the state `no_text`: a picture, say, or a
chat without words.

## The switch

In the signed-in browser of the one account, as an administrator; for everybody else the addresses don't exist.

- `GET /api/novie-door`: `{"on", "saved", "changedAt", "token": {"id", "label", "lastUsedAt"} or null, "diary"}`. `saved` is
  false after an "off" that couldn't be stored: it holds, but only until the server starts again. `changedAt` is null then.
- `POST /api/novie-door` with `{"on": true}` or `{"on": false}`: the same, as it is afterwards. After an "off"
  also `connections`: `closed` (every connection is gone) or `closing` (one isn't gone yet although it was ended by force)
- `GET /api/novie-door/last`: what she did last

Off holds from the moment it is pressed: what is under way sends nothing more, every open connection ends, and a new one
gets the one word `off`. The answer waits up to two seconds until the connections are gone; what is left then is ended by
force, and the server's log gets their number. "Closing" never means "still allowed". Off holds until the next "on" or restart even if it can't be
stored; the answer is then 503 with `connections`, and `saved` stays false until an "off" is stored. `saved` is false too
when the switch's file can't be read at the start: she stays out until he sets it again. The last press counts, also from
two tabs at once: an "off" always wins over an "on" that began before it. Nothing of hers can delay it.

**The log** (`novie-door-log.jsonl` in the account's folder) has the time, one word for what it was, the project's id, whether
it was a chat that used the Diary, and one word for how it went. It is the word she got herself: `missing`, `diary_off`, `off`,
`slow`, `too_long`, `no_text`, or `unavailable` (something of Noevia's own didn't work, so she got nothing). `ok` stands only where
a list came, or text of what she read. No title, no text, no id of a chat. It keeps the newest 500.
If it can't be written, nothing is answered.

## Setting it up

| Setting of `web` | Value |
|---|---|
| `NOEVIA_NOVIE_DOOR` | `1`. Unset, empty or `0` is off |
| `NOEVIA_NOVIE_DOOR_ACCOUNT` | The account's id |
| `NOEVIA_NOVIE_DOOR_BIND` | `<private address>:<port>`, or `auto:<port>` in a container with an address of its own |
| `NOEVIA_NOVIE_DOOR_CLIENT` | The one private address she comes from |
| `NOEVIA_NOVIE_DOOR_CERT_FILE` | The certificate (PEM, one) |
| `NOEVIA_NOVIE_DOOR_KEY_FILE` | Its private key (PEM), `0400`, owned by the app's user (`10001`) |
| `NOEVIA_NOVIE_DOOR_HER_KEY_FILE` | The public half of her key (PEM), as `noevia key` shows it |

With the switch on and a setting missing or wrong, the server doesn't start and names the setting.

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-256 -nodes -days 3650 \
  -subj "/CN=novie-door" -addext "subjectAltName=IP:192.0.2.10" -keyout server.key -out server.pem
```

`192.0.2.10` stands for the private address of the server. Her machine gets `server.pem`, and her command trusts exactly that
file. In a container with an address of its own, publish the port on the private address only
(`"192.0.2.10:8098:8098"`) and never through a proxy. The address she comes from must reach the container unchanged;
if Docker replaces it with the bridge's address, every request ends without an answer.

**Her key** is made on the server by a command, not by a page or a route:

```sh
noevia-server --novie-door-key <new folder>
```

It needs the app's data folder and the two settings `NOEVIA_NOVIE_DOOR=1` and `NOEVIA_NOVIE_DOOR_ACCOUNT`, and the app may run or
be stopped. It makes the folder (it must not exist, and must not lie in the app's data, which is backed up) and writes the token
into `token` in it, readable only by the user it runs as. It prints the key's id, never the token, and each key made or ended is
a line in the audit log. Running it again ends the old key and makes a new one. She fetches the file once, then it is deleted.

To turn it off: his switch, at once. To take it away: `NOEVIA_NOVIE_DOOR=0`, recreate `web`, revoke the token.
