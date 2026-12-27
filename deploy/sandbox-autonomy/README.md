# Sandbox walls (bounded autonomy, Tier 1)

Agents may build, run, fix and reuse their own tools without asking, **inside these walls**. The
walls are enforced by the container runtime and by `sandbox-model-proxy`, not by the agent.

| Wall | Enforced by | Proven by |
|---|---|---|
| No Diary, brain, database or secrets | the only bind mount is `/tools` | `probe.py`, `attest.py` |
| No Docker socket, no host | no such mount; internal network with no host address | `probe.py` |
| Unprivileged, no capabilities, read-only root | compose | `probe.py`, `attest.py` |
| Process, memory, CPU and file-size limits | compose | `probe.py`, `attest.py` |
| No account changes, purchases, e-mail or cloud calls | no route out; the proxy refuses `CONNECT` and forward requests | `probe.py`, `rs/bins/sandbox-model-proxy/tests` |
| No cloud spend | the proxy serves only while the gateway reports the token's scopes as exactly `inference:local` (`GET /v1/token`); `provider:` refused | proxy tests, gateway test, `test-walls.sh`, `attest.py` |
| Owner chat takes the GPU | proxy polls `GET /gate/v1/user-active` and cuts running replies | `test-walls.sh`, proxy tests |

## Run the gate

```sh
cargo build --release -p sandbox-model-proxy
SMP_BINARY=$PWD/sandbox-model-proxy PROXY_IMAGE=<glibc image@sha256> deploy/sandbox-autonomy/test-walls.sh
```

It starts a disposable project with a synthetic gateway and gate, so it uses no model and no data.

## Before automatic approval is switched on

1. `test-walls.sh` prints `WALLS: PASS` on the machine that will run the sandbox.
2. `attest.py --container <sandbox> --tools-dir <dir> --sandbox-image <image@sha256>
   --gateway <host:port> --gate <host:port> --outer-network <name> [--outer-peer <container> ...]
   --proxy-image <image@sha256> --proxy-sha256 <digest of the built binary>` prints
   `walls: ok` for the running sandbox. It inspects the sandbox and the proxy: images, environment
   (an allowlist), mounts, networks, limits, the proxy's program, the gateway and gate it is set to
   and, through the proxy, its token's scopes and whether the gate behaves as the inference gate
   (its health, the owner flag for this token, refusals without it). So that a name cannot be
   pointed elsewhere, no container may set extra hosts, DNS options or links, the proxy's way out
   must be `--outer-network` holding exactly the `--outer-peer` containers (none when the gateway
   and gate run outside Docker), and the sandbox may not answer to their names. Images are checked
   by the digest the running image carries, so pull them by digest; a local build has none.
   It does not prove who answers at the gateway's address; the gate check catches a stand-in, not a
   deliberate imitation.
3. A security review has read both outputs.

Automatic approval stays **off** until then; nothing in this folder switches it on.

## The self-test runner

Agent-written self-tests run in the `tester` container of `compose.keeper.yaml`, never in the
keeper. `test-runner-walls.sh` (with `SK_BINARY`) proves its walls with synthetic jobs, and
`attest.py --runner <tester> --jobs-dir <dir> --results-dir <dir> --keeper-sha256 <digest>
--sandbox-image <image@sha256>` checks the running one. Both are needed, like the two checks above, before automatic approval.

## Who sees the sandbox

Nobody through the app: its page for what the agent built, repaired or undid is gone, and the app server
no longer asks the keeper. The keeper itself still answers whoever holds its token.

The keeper swaps a restored folder into place by name. An agent process whose working directory is
inside a tool that is rolled back or undone has to enter the folder again.

## What these walls do not allow yet

- **No web access at all.** A forward proxy cannot see the method or path inside TLS, so it cannot
  tell reading a page from buying something on it. Read-only web access needs its own design.
- **No MCP servers.** A connector call runs outside the sandbox with the person's credentials, so
  no wall here would stop a change it makes. Sandbox tools only.
- **Disk:** single files are capped (`fsize`); the tools folder as a whole has no hard quota. Put it
  on a size-limited filesystem.
