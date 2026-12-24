# Whose address Noevia sees behind proxies

Sign-in limits count per address, and the address is kept with every session and in the audit log. With
a proxy in front, every connection comes from the proxy, so Noevia has to be told whose word to take.

| Settings of `web` | The address |
|---|---|
| `TRUST_PROXY` off | The connection's own. Right without a proxy |
| `TRUST_PROXY=true` | The last entry of `X-Forwarded-For`. Right with exactly one proxy |
| `TRUST_PROXY=true` and `NOEVIA_TRUSTED_PROXIES` | The first one, read from the right, that isn't one of your proxies. For two or more |

`NOEVIA_TRUSTED_PROXIES` holds the addresses of **all** your proxies, separated by commas, each as the
next one sees it. For visitor → tunnel program → TLS proxy → Noevia:

```yaml
      NOEVIA_TRUSTED_PROXIES: "<TLS proxy, as Noevia sees it>,<tunnel program, as the TLS proxy sees it>"
```

It takes IPv4 and IPv6 addresses and networks up to a `/24` or a `/64`. With anything else in it, or
without `TRUST_PROXY=true`, the web server doesn't start and says which entry is wrong. Unset or empty,
nothing changes.

**Name single, fixed addresses, not a container network.** Whoever connects from a named address can
claim any address. Docker can show people from your home network as the network's gateway (usually the
one ending in `.1`): with the whole network named, they could try passwords under a new address each time.
Give the two containers fixed addresses, so that recreating them changes nothing.

Every proxy must add the caller's address to `X-Forwarded-For`, or replace the header with it. One that
passes on what the visitor sent lets the visitor choose. Some proxies drop the list of the one before
them until told to trust it (Caddy: `trusted_proxies`); then you see the tunnel program instead of the
visitor.

## Finding the addresses

No counting and no guessing: ask Noevia one step at a time, signing in through the public address from a
phone on mobile data. After each step the newest entry in **Settings > Security > Signed-in devices**
(`ip` in `GET /api/profile`) is the next address.

1. Set `TRUST_PROXY=true` and `NOEVIA_TRUSTED_PROXIES=127.0.0.1`, recreate `web`, sign in. The entry shows
   the proxy that connects to Noevia.
2. Put that address in instead of `127.0.0.1`, recreate, sign in. It shows the one before it.
3. Go on, adding each address, until the entry shows the phone's own public address. Then the list is
   complete. If the last address stays, that proxy got no list from the one before it: see above.

Do it when nobody else needs to sign in: until the list is complete, visitors still share one count.

## With the setting on

- Five wrong passwords block one address for one account for 15 minutes, no longer everybody. The other side of that:
  someone with many addresses gets five tries from each. An account with two-factor sign-in on needs a code as
  well, and those tries also count per account.
- An IPv6 `/64` counts as one address, since one household or rented server has a whole one.
- The DAV listener keeps counting by connection.

## What is kept

The audit log keeps the address and the browser line (one line, 300 characters at most) with `auth.password`, `auth.passkey`,
`auth.mfa`, `auth.mfa.recovery`, `passkey.add`, `recovery.create` and `recovery.complete`, as `address`
and `userAgent` in the entry's `detail`. No page and no API shows the audit log, to administrators either:
it is read in the database, by whoever has the server or a backup. Entries have no end date, and
deleting an account leaves its entries, with these two, under the account's id.

A passkey keeps the browser line it was made with. `GET /api/profile` gives it to the account itself as
`passkeys[].madeWith`, `null` for passkeys made before this version, beside `lastUsedAt`.
