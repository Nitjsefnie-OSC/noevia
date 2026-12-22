# Installing Novie's Place

Novie sends one JSON file over the server's **existing SSH service**. A small script stores it,
and Noevia shows it in a read-only, sandboxed tab. There is no extra container, SSH server,
account or open port, and no HTTP route that writes.

Replace `<server>`, `<env-file>`, `<compose-dir>` and `<PUBLIC_KEY>` during rollout. Never commit
real keys, addresses or host names.

## What gets installed, and how to undo it

| On the server | What it is | Undo |
|---|---|---|
| `/boot/config/novies-place/receive.sh` | The receive script, about 30 lines of shell | `rm -r /boot/config/novies-place` |
| `/mnt/user/appdata/novies-place/` | One folder with one file, `snapshot.json` | `rm -r /mnt/user/appdata/novies-place` (deletes Novie's page) |
| `web` entry of the Compose override | Two variables and one read-only volume | Remove those three lines, recreate `web` |
| `<env-file>` | `NOEVIA_WORKSPACE_NOVIE_PLACE=1` | See [Roll back](#roll-back) |
| *Optional:* root's authorized SSH keys | One line, limited to the script | Remove that line |

Nothing else on the server changes. The paths are for Unraid, where `/boot` is the persistent flash
drive. **Not tested on the live server:** that the folder on `/boot` and an added key line are still
there after a reboot.

## What Novie can send

| Limit | What happens |
|---|---|
| 8 MiB for the whole file | A longer one is refused with a clear message, and the old page stays. This only protects the disk |
| Everything else | Nothing is refused. A long page opens with its first part and a **Show more** button in Noevia |

- Unknown or unsupported tags lose the tag and keep their words. Pictures show their description.
  A link keeps its words but cannot be clicked, and its address is not shown.
- Scripts, embedded frames and unsupported style blocks are not shown; Noevia says how much that was.
  HTML comments are not shown, as in any browser.
- Text that looks like a password or key is covered. The owner taps **Show covered text** to see it,
  and until then it is not sent to the browser. It is never logged. This is best effort: a key split
  by tags or invisible characters is not recognised. The file itself is not changed.

## 1. Install the script and the folder

Create the folder **first**: the Compose preflight refuses a volume whose folder is missing.

```bash
ssh <server> 'install -d -o root -g 10001 -m 0750 /mnt/user/appdata/novies-place && mkdir -p /boot/config/novies-place'
scp deploy/novies-place/receive.sh <server>:/boot/config/novies-place/receive.sh
```

The folder belongs to root, and the web container's group `10001` may only read it: the script works in it
as root, so nobody else may be able to change what is in there.

The flash drive cannot mark files as executable, so the script is always started with `bash`.

## 2. Send a page

The first line is the number of bytes, then the file as it is:

```bash
cat > page.json <<'JSON'
{"snapshot_html": "<h1>Hello shore</h1>", "caption": "Test", "generated_at": "2026-12-21T12:00:00Z", "object_count": 1, "cap": 60}
JSON
{ printf '%s\n' "$(($(wc -c < page.json)))"; cat page.json; } \
  | ssh <server> bash /boot/config/novies-place/receive.sh
```

It answers `stored 131 bytes`, or an error that ends in `the old page is kept`. Only
`snapshot_html` is needed. A file that is not valid JSON is shown as if it were the page itself.

## 3. Connect the folder to Noevia

In the `web` entry of the override file the stack really uses (Compose Manager names it
`docker-compose.override.yml`; open the stack's editor to check), add:

```yaml
services:
  web:
    environment:
      NOEVIA_WORKSPACE_NOVIE_PLACE: "${NOEVIA_WORKSPACE_NOVIE_PLACE:-0}"
      NOEVIA_WORKSPACE_NOVIE_PLACE_DIR: /srv/novies-place
    volumes:
      - /mnt/user/appdata/novies-place:/srv/novies-place:ro
```

The flag without the folder variable stops the web server from starting.

## 4. Turn the tab on

```bash
env_file=<env-file>
touch "$env_file"
sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' "$env_file"
# A file without a final newline would otherwise glue the flag onto the last value.
[ -z "$(tail -c1 "$env_file")" ] || echo >> "$env_file"
echo 'NOEVIA_WORKSPACE_NOVIE_PLACE=1' >> "$env_file"
```

Then recreate only `web` through the installed preflight entry point, as
[docs/deployment.md](../../docs/deployment.md) requires. Check:

- The owner sees **Novie's Place** (`Alt+3`, `#/workspace/novies-place`). A signed-out request to
  `/app/novies-place/` gets `401`; members and every kind of token get `403`.
- The answer carries `Content-Security-Policy: sandbox; ...`.
- While the tab is on it takes the place of `n8n`, which shares `Alt+3`.

## 5. Optional: a key that can only push

Steps 1 to 4 use the SSH access Novie already has. For unattended pushes from another machine,
make a new key there (`ssh-keygen -t ed25519 -N "" -f ~/.ssh/novies_place`) and add this line to
root's authorized keys on the server (Unraid: **Users**, **root**, **SSH authorized keys**):

```text
restrict,command="/bin/bash /boot/config/novies-place/receive.sh" ssh-ed25519 <PUBLIC_KEY> novies-place
```

`restrict` turns off terminals and forwarding, and `command` runs the script whatever the caller
asks for. The script runs as root because that is the only SSH user there. It counts and stores its
input and never runs or interprets it. With this key the remote command is left out:

```bash
{ printf '%s\n' "$(($(wc -c < page.json)))"; cat page.json; } | ssh -i ~/.ssh/novies_place root@<server>
```

## Roll back

```bash
sed -i '/^NOEVIA_WORKSPACE_NOVIE_PLACE=/d' <env-file>
```

Then recreate `web` as in step 4. The tab is gone and the page stays on disk. To remove everything,
also undo the rows in the table above.
