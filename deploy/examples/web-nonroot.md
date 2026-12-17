# Web runs unprivileged (#4183)

The web container used to run as root with Docker's default capabilities. The compose files now start it as uid/gid
`10001:10001` with every capability dropped and `no-new-privileges`. `web-supervisor.sh --require-hardened` (web's
`command`) refuses to start unless that is true: not root, `NoNewPrivs` set, `CapEff` empty.

## What was checked

| Area | Finding | Handled by |
|---|---|---|
| State directory (`/app/server/ui-data`, the only bind mount) | Existing files are root-owned. | `web-init`: one-shot, hands entries owned by root to 10001, idempotent. |
| Docker socket | Not mounted anywhere in web. | Nothing to do. |
| Ports | 8021, 8022 (MCP, loopback), 9021 (legacy loopback) are all above 1024. | Nothing to do. |
| `/proc` | Only `/proc/meminfo` and `/proc/self/fd` are read; both work unprivileged. | Nothing to do. |
| Home and `/tmp` | A non-root uid has no home; node and git want one. | The supervisor sets `HOME=/tmp` when `$HOME` is not writable. |
| Passwd entry | `os.userInfo()` throws for a uid with no entry. | `build/web.Dockerfile` adds user `noevia` (10001). The image's default user stays root. |
| `CODE_EGRESS_KEY_UID` | The egress key directory must be owned by web's uid. | Set `CODE_EGRESS_KEY_UID=10001` and own the directory by 10001 before enabling the egress profile. |

## Capabilities cannot be added back

Docker leaves a non-root process with no effective capability even when one is added: `--user 10001 --cap-add CHOWN`
gives `CapBnd` 1 and `CapEff` 0 (checked on Docker 29.9, with and without `no-new-privileges`). So web has no
`cap_add`, and anything that needs a capability has to be done by a root service (`web-init`) or not at all.

## Code mode (needs a decision before it runs unprivileged)

Two Code paths need privilege web no longer has, so the Code override must not be combined with this profile as it stands:

* Worktrees handed to another user: `CODE_HARNESS_USER` makes web `chown` each tree to the sandbox uid
  (`core/server/code-workspace.cjs`, `rs/crates/code-workspace` `chown_tree`), and web later reads and removes
  trees that user owns. Both need `CAP_CHOWN` and `CAP_DAC_OVERRIDE`.
* The verifier's socket is root-owned, mode 0770 (`code-verify`).

Either run the sandbox as the same uid (`CODE_HARNESS_USER=10001:10001`, sandbox `user: "10001:10001"`, the verifier's
socket group-readable by 10001), or keep web on `web-root.override.yml` while Code is enabled. `web-root.override.yml`
is the supported exception.

## Upgrade

1. Deploy the new image and compose file. `web-init` runs first and exits; web starts as 10001.
2. Check: `docker logs <web>` shows `hardening: uid=10001 capeff=0000000000000000 nonewprivs=1`, and
   `docker exec <web> sh -c 'grep -E "^(Uid|CapEff|NoNewPrivs)" /proc/self/status'`.
3. The first start after an upgrade is the canary (not part of this change).

## Rollback

Either add `-f deploy/examples/web-root.override.yml` (needs Compose 2.24 or newer) and `up -d`, or revert the `web`
hunk and the `web-init` service. Nothing is chowned back: root reads files 10001 owns, and the next `web-init` run hands
back anything root wrote meanwhile. An image built before this change has no passwd entry for 10001, so roll the image
back only together with the compose file.
