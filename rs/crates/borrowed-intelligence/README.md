# borrowed-intelligence (v4 buildout 1F)

Owner-controlled borrowed intelligence on a **mock loopback endpoint only**. Library, default OFF,
wired to nothing: it adds no switch, changes no switch inventory and is not called by
`noevia-server`. Wiring it in, or any setting that turns it on, needs separate security approval.

One part has a caller: `looks_like_credential`, a pure scan of a text, is what noevia-server's `chat_suggest.rs` asks before a
suggested fact is shown or kept.

Design source: `sources/BORROWED-INTELLIGENCE.md` (owner idea and endorsed design, 2026-12-11) and
`Goal-v4-proposal/BUILDOUTS.md` section 1F.

## How the design maps to code

| Design rule | Where |
|---|---|
| Grant per provider, intermediary, model, endpoint, purpose, project, data category, expiry; once or until expiry | `grant.rs` (`BorrowGrant`, `Usage`) |
| The serving endpoint is shown and bound, not a label | `boundary::Registry`: the grant names an endpoint **id**; address, provider, intermediary and model come from the trusted registry, never from the caller |
| Selective read access; read access is separate from tools, actions, payments | no tool/action/payment field exists; `tools::handle_proposals` refuses every proposal and tool proposals are crate-private |
| Smallest relevant packet from goal, evidence, constraints, prior attempts, expected result | `packet::compile`, closed `Category` list |
| Consent before context, attachments, tool results, retries; a fallback needs its own grant | `boundary::Borrower::dispatch`, one path for every attempt; a grant serves one attempt per `run`, a `window` grant included |
| On denial or expiry continue locally; revocation cancels pending sends | `Borrower::run`; `Ledger::send_gate` makes the last check and the write one critical section against `revoke` |
| Revocation and use survive a restart | `Ledger::open` with a `Persist` sink: consume and revoke are written inside the lock before they return; a failed write refuses the send. `open` holds an exclusive lock until the ledger drops (`Persist::acquire`, required: a sink that cannot be shared says so itself). `FileStore` takes an `flock` on the ledger's **directory**, by its real path, so there is no lock file to delete and `.`, `..` or a symlinked directory reach the same lock; a ledger file that is a symlink or has a second hard link is refused. **One ledger per directory**, one owner per ledger (a second would double-spend a once grant and lose revocations). The directory is resolved **once**, at first use, and serves the lock, every read and every write; the temp file, the rename and the fsync are done relative to the directory handle the lock holds (`openat`/`renameat`), never by path, so a directory swapped in under the path cannot receive a snapshot; a symlink in the path that is repointed later (a blue/green flip of `current`) does not move an open ledger, and a directory replaced under it stops its writes. Keep the ledger in a directory that does not change between releases |
| Record decision metadata without payloads | `Decision`, `Ledger::snapshot`; `Debug` of items, requests, packets and attempts is redacted |
| Existing Brain egress and sealed Diary rules stay binding | required `Source` on every item (`Unknown`, `Diary`, held `Brain` are withheld); `provider_egress::egress_refusal`; origin project must equal the grant's project. `Policy` has no `Default`: the Diary project id is required, items from that project are withheld, and `Borrower::prepare` refuses any grant or request that names it (and any policy whose id is not a plain identifier: empty, or with a space, newline or non-ASCII character) |
| Never expose passwords, card details, raw credentials | `packet::credential_values` (labelled values in any case, glued or suffixed; PIN and CVV codes; card numbers in any whitespace, `-` or `/` separation, NFKC; prefixed keys; JWTs; entropy incl. base64url); values are also deny-listed |

## Reuse of the `ngr1` egress grants

Same pattern as `egress::grant` (docs/egress-grant-contract.md): canonical payload in a fixed key
order, HMAC-SHA256 over `prefix + base64url(payload)` checked in constant time **before** parsing,
exactly one valid encoding, strict base64url (`egress::b64url_*`), 22-character nonces from 16
random bytes (`nonce_from`), `Debug` of the key redacted, time and randomness injected. Differences,
on purpose:

- Prefix `nbi1.` and key label `borrowed-intelligence-grant`, so an egress grant never verifies here.
- No `act`/`idle`/`task`/`hosts`; the fields are the binding listed above plus `use` (`once`|`window`).
- Revocation is durable ledger state (all / provider / intermediary / model / one grant), not a
  signed revoke token. A nonce revocation ignores `iat`; the other scopes cover grants with
  `iat <= revoke time + clock skew`, so a grant minted just before the revoke with a future `iat`
  cannot escape. A new grant for a revoked scope needs `iat` after that
  (`Ledger::grants_allowed_after`).
- **Contract for every minter** (this crate's `mint(key, grant, now)` and the server-side one):
  refuse an `iat` later than the minter's own `now` (no skew allowance: the 60 s skew is the budget
  for the difference between the minter's clock and the ledger's, and the ledger spends all of it).
  A grant is never issued ahead of time, so a revocation made at time T covers every grant that
  exists at T, and `exp <= now + skew + lifetime`. A revocation never moves the ledger's clock
  mark, so a revoke at a wrong future time cannot make later grants read as *expired*. It does
  still cover every grant (revoke-all) or every grant of its scope up to that time, and it is
  saved: after a revoke-all at a time ten years ahead, new grants read as *revoked* until the real
  clock reaches it. That fails closed; the owner must know the clock was wrong. There is no
  "lift revocation" action yet.
  Revocations are kept until `revoke time + skew + lifetime` (a nonce revoked from the grant,
  `Ledger::revoke_grant`, until that grant's own `exp`).

## The scan, and what it cannot do

Withheld text and credential values form a deny list matched on a normalised form (invisible
characters out, NFKC, lower-case, whitespace out). It is applied to each item, to the joined item
texts and to the final bytes. Text too large to scan is withheld or refuses the send; it is never
skipped. It catches verbatim text and excerpts of 24+ characters or 12+ character tokens, in any case,
spacing or wrapping. It does **not** catch paraphrase, look-alike (confusable) characters from other
scripts, or an encoding such as base64. The category grant and the source rules are the primary
controls; the scan is the second line. A quoting item is withheld whole, not redacted to a span.

The credential detector runs on the raw text and again on the text as a reader sees it (invisible
characters out, NFKC, so a zero-width character, a soft hyphen, full-width letters or a no-break
space cannot hide a label or a token). A credential cut across two or three neighbouring items is
found by scanning those windows joined; the items of the window are withheld. The deny list is one
Aho-Corasick automaton: a scan costs the text length plus the matches, whatever the number and the
lengths of the entries. The list holds at most 4 MiB; past that the send is refused as incomplete.
A label such as `password` or `secret_key` is a credential field whatever follows it
(`password_confirmation`, `secret_key_base`, `password_field`, `passwordField`, `password_hint`,
`PASSWORD_PRIMARY`). Only the **last word** of the label is judged against the harmless list
(`count`, `limit`, `policy`, `url`, `file`, `type`, `name`, `id`, ...; `field`, `label`, `hint` and
`input` are not on it), so `db_password_policy_value` is still a credential label; and even a harmless
ending is a setting only when the value looks like one (a signed/approximate/scientific number,
a real time/size duration or compound duration such as `1h30m`/`1.5s`, a valid URL or clean
POSIX/Windows path, a plain word without mixed-case randomness, a lowercase hyphenated identifier
under `name`/`type`, a narrow regex under `regex`/`pattern`, or a `{placeholder}` template under
`format`): `password_policy: Summer2024!x`, `secret_name: CorrectHorseBatteryStaple`,
`password_file: /Summer2024!x`, `secret_type: 2024abc`, and `api_key_type: x://...` are flagged,
as are UUIDs/ULIDs under `*_id`. Known residual limits (plain lowercase words like `swordfish`,
the first token of a quoted multi-word phrase, and plain numeric ids like `48291375`) are pinned in `tests/prereqs_3939.rs`. A short bare number from a flagged value
(`max_token_count = 4096`) is not added to the list, so one false positive cannot withhold every
item that mentions the number. A hex value under a git-reference name (`*_REV`, `*_REF`, `*_ID`,
`*_TAG`, `*_BASE`, `*_HEAD`, `*_VERSION`) is skipped only at exactly 40 or 64 characters; a 128-hex
secret under `SIGNING_BASE` or `KEY_VERSION` is caught. Digest names (`*_SHA256`, `*_CHECKSUM`,
`*_DIGEST`, `*_HASH`, `*_COMMIT`) keep their exemption at any length.
A send has an overall deadline (30 s for the request, head and body together): a remote that stops
reading cannot hold the send gate. Reading the reply has its own overall deadline (30 s) and ends at
the reply's `Content-Length`, so a remote that leaves the socket open after a complete answer costs
no wait, and one that drips its answer cannot hold `send`, or stop `run` from continuing locally.
Response framing is **strict and fail-closed**: any `Transfer-Encoding` header (alone or with
`Content-Length`), duplicate `Content-Length` headers (even identical), non-digit/`+`/comma-separated
or overflowing `Content-Length`, whitespace before `:` on framing headers, obs-fold lines, bare
CR/LF inside headers, or a body truncated before `Content-Length` is rejected immediately once the
header block arrives. Trailing bytes after a valid `Content-Length` are dropped; replies without
either framing header are read to EOF within the deadline and byte cap.
A `run` has **one** time budget for all its attempts (`RUN_BUDGET`, 60 s; `Borrower::with_run_budget`
to change it). Each connect (`Transport::connect_by`, capped at 3 s) and connection is bounded by
the run's remaining time; the limit is re-checked after connect and inside the send gate before
spending the grant, so a budget that expires during connect leaves a `once` grant unspent and records
`run_deadline` with 0 items sent. Retries and fallbacks cannot add up to 63 s each. The
decision record's `sent_items` is the packet's item count whenever any byte was, or began to be,
written (a 503, a 429 or a timed-out write included), and 0 only when nothing left the machine.

## Provenance, verification and rollback (1F: "retain only independently verified procedures")

- 1F retains **no** learned procedure, skill, tool or memory: nothing in this crate stores or
  replays a borrowed model's output as a method. Any later retention path must record the grant
  that produced it (provider, model, purpose, project), the verification that cleared it and how to
  remove it; the `Decision` record already carries the first part, without payloads.
- Verification: the tests in `tests/` run against the loopback mock with synthetic markers.
  `tests/review_fixes.rs` has one or more tests per finding of the T2 security review of #3910;
  independent review is by L0 before merge.
- Rollback: the feature is off by default and unreferenced, so rollback is leaving the flag off or
  reverting the commits that add the crate and its `Cargo.lock` entry. No data, schema, setting or
  deployed service changes with it. The ledger file a host chooses is the only state it would write.
