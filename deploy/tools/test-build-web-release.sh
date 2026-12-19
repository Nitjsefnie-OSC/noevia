#!/usr/bin/env bash
# Stubs docker with a PATH shim; runs on macOS bash 3.2 and Linux.
set -u
here="$(cd -- "$(dirname -- "$0")" && pwd)"
script="$here/build-web-release.sh"
dockerfile="$here/../../build/web.Dockerfile"
work="$(mktemp -d "${TMPDIR:-/tmp}/build-web-release-test.XXXXXX")"
trap 'rm -rf "$work"' EXIT
sha=682a45e
# An assembled release tree (deploy/tools/assemble-release.sh) and a monorepo-style context.
mkdir -p "$work/bin" "$work/ctx/noevia/build" "$work/plain"
# A pre-consolidation tree's Dockerfile mounts the gh_read secret; a monorepo tree's (mono/) does not.
echo 'RUN --mount=type=secret,id=gh_read,required=true true' > "$work/ctx/noevia/build/web.Dockerfile"
touch "$work/plain/Dockerfile"
mkdir -p "$work/mono/noevia/build" && echo 'COPY rs-pins/ /pins/' > "$work/mono/noevia/build/web.Dockerfile"
printf 'NOEVIA_SHA=%s\nNOEVIA_WEB_SHA=%s\nNOEVIA_CORE_SHA=%s\n' "$sha" \
  aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb > "$work/ctx/release-refs"
printf 'NOEVIA_SHA=%s\nNOEVIA_LAYOUT=monorepo\n' "$sha" > "$work/mono/release-refs"
log="$work/calls"
cat > "$work/bin/docker" <<SHIM
#!/usr/bin/env bash
echo "\$*" >> "$log"
if [ "\$1" = run ]; then
  case "\$*" in
    *"--entrypoint /usr/local/bin/noevia-web-supervisor"*)
      cat "$work/supcheck"
      exit "\$(cat "$work/supcheck.rc" 2>/dev/null || echo 0)" ;;
    *"NOEVIA_WEB_SUPERVISOR_BIN="*)
      echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_BIN override refused in shipped image" >&2
      exit 2 ;;
    *"/app/web-supervisor.sh --check"*)
      cat "$work/supcheck"
      exit "\$(cat "$work/supcheck.rc" 2>/dev/null || echo 0)" ;;
    *"NOEVIA_WEB_SUPERVISOR_RUST=SECRET_INVALID_SENTINEL"*)
      echo "web-supervisor: NOEVIA_WEB_SUPERVISOR_RUST must be unset, empty, 0 or 1; refusing to start" >&2
      exit 2 ;;
    *) cat "$work/versionjson" ;;
  esac
fi
SHIM
chmod +x "$work/bin/docker"
export PATH="$work/bin:$PATH"
# A synthetic read token (lib/gh-read.sh): the build gets it as a BuildKit secret, never as an argument.
export NOEVIA_READ_TOKEN=qa-synthetic-read-token
fails=0; passes=0
check() { if eval "$2"; then passes=$((passes+1)); echo "ok - $1"; else fails=$((fails+1)); echo "FAIL - $1"; fi; }

printf '{"version":"%s"}\n' "$sha" > "$work/versionjson"
bash "$script" "$sha" "$work/ctx" >/dev/null 2>&1; rc=$?
check "good build exits 0" '[ $rc -eq 0 ]'
check "passes COWORK_VERSION build-arg" 'grep -q -- "--build-arg COWORK_VERSION=$sha" "$log"'
check "enables the Dockerfile guard" 'grep -q -- "--build-arg REQUIRE_RELEASE_VERSION=1" "$log"'
check "passes OCI_REVISION build-arg" 'grep -q -- "--build-arg OCI_REVISION=$sha" "$log"'
check "passes OCI_SOURCE build-arg" 'grep -q -- "--build-arg OCI_SOURCE=" "$log"'
check "passes OCI_VERSION build-arg" 'grep -q -- "--build-arg OCI_VERSION=$sha" "$log"'
check "passes OCI_CREATED build-arg" 'grep -q -- "--build-arg OCI_CREATED=" "$log"'
check "tags cowork-web:<sha>" 'grep -q -- "-t cowork-web:$sha" "$log"'
check "builds noevia/build/web.Dockerfile with the tree as context" \
  'grep -q -- "-f $work/ctx/noevia/build/web.Dockerfile" "$log" && grep -q -- " $work/ctx\$" "$log"'
check "passes the read token as the gh_read BuildKit secret, not its value" \
  'grep -q -- "--secret id=gh_read,env=NOEVIA_READ_TOKEN" "$log" && ! grep -q qa-synthetic-read-token "$log"'
: > "$log"
NOEVIA_READ_TOKEN= NOEVIA_READ_TOKEN_FILE="$work/no-such-token" bash "$script" "$sha" "$work/ctx" >/dev/null 2>"$work/err"; rc=$?
check "no read token fails clearly without building" \
  '[ $rc -ne 0 ] && grep -q "no GitHub read token" "$work/err" && ! grep -q -- "--secret" "$log"'
printf 'qa-file-token\n' > "$work/token"; : > "$log"
NOEVIA_READ_TOKEN= NOEVIA_READ_TOKEN_FILE="$work/token" bash "$script" "$sha" "$work/ctx" >/dev/null 2>&1; rc=$?
check "a host token file is passed by path" '[ $rc -eq 0 ] && grep -q -- "--secret id=gh_read,src=$work/token" "$log" && ! grep -q qa-file-token "$log"'

: > "$log"
NOEVIA_READ_TOKEN= NOEVIA_READ_TOKEN_FILE="$work/no-such-token" bash "$script" "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "a monorepo tree builds with no read token and no secret" \
  '[ $rc -eq 0 ] && grep -q -- "-f $work/mono/noevia/build/web.Dockerfile" "$log" && ! grep -q -- "--secret" "$log"'

printf '{"version":"0.2.0+abc"}\n' > "$work/versionjson"
bash "$script" "$sha" "$work/ctx" >/dev/null 2>&1; rc=$?
check "mis-stamped version.json fails" '[ $rc -ne 0 ]'
printf '{"version":"%s"}\n' "$sha" > "$work/versionjson"

: > "$log"
bash "$script" >/dev/null 2>&1; rc=$?
check "missing sha fails without building" '[ $rc -ne 0 ] && [ ! -s "$log" ]'
bash "$script" "not-a-sha" "$work/ctx" >/dev/null 2>&1; rc=$?
check "non-sha argument fails without building" '[ $rc -ne 0 ] && [ ! -s "$log" ]'
bash "$script" "$sha" "$work/plain" >/dev/null 2>&1; rc=$?
check "a monorepo-style context (no assembled tree) fails without building" '[ $rc -ne 0 ] && [ ! -s "$log" ]'
bash "$script" 1234567 "$work/ctx" >/dev/null 2>&1; rc=$?
check "a tree assembled at another sha fails without building" '[ $rc -ne 0 ] && [ ! -s "$log" ]'

: > "$log"
(cd "$work/ctx" && COWORK_SOURCE_DIR= bash "$script" "$sha" >/dev/null 2>&1); rc=$?
check "defaults to the current directory" '[ $rc -eq 0 ] && grep -q -- "-f ./noevia/build/web.Dockerfile" "$log"'
: > "$log"
COWORK_SOURCE_DIR="$work/ctx" bash "$script" "$sha" >/dev/null 2>&1; rc=$?
check "defaults to COWORK_SOURCE_DIR when set" '[ $rc -eq 0 ] && grep -q -- "-f $work/ctx/noevia/build/web.Dockerfile" "$log"'

# Remote build-host mode (--build-host / NOEVIA_BUILD_HOST_SSH) and explicit --local-build fallback.
ssh_log="$work/ssh.calls"
cat > "$work/bin/ssh" <<SHIM
#!/usr/bin/env bash
echo "\$*" >> "$ssh_log"
# Drain stdin (tar stream or remote build script) and emit version.json on the build step.
cat >/dev/null
case "\$*" in
  *"df -Pk"*)
    if [ "\${FAKE_SSH_FAIL:-0}" = "1" ]; then
      echo "ssh: simulated failure" >&2
      exit 255
    fi
    sh -c "\${@: -1}" ;;
  *"bash -s --"*)
    # Re-parse the remote command the way the remote login shell would, and record its argv.
    remote_cmd="\${@: -1}"
    eval "set -- \${remote_cmd#bash -s -- }"
    printf '%s\n' "\$@" > "$work/remote.argv"
    cat "$work/versionjson" ;;
esac
SHIM
chmod +x "$work/bin/ssh"
cat > "$work/bin/df" <<'DFSHIM'
#!/usr/bin/env bash
avail="${FAKE_DF_AVAIL_KIB:-1048576}"
if [ -n "${FAKE_DF_LOG:-}" ]; then
  printf '%s\n' "$*" >> "$FAKE_DF_LOG"
fi
if [ "${FAKE_DF_FAIL:-0}" = "1" ]; then
  echo "df: simulated failure" >&2
  exit 1
fi
source_dev="${FAKE_DF_SOURCE:-/dev/fake}"
printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\n'
printf '%s 2097152 1048576 %s 50%% /\n' "$source_dev" "$avail"
DFSHIM
chmod +x "$work/bin/df"

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --ssh-opt -p --ssh-opt 2222 --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--build-host runs over ssh without calling local docker" '[ $rc -eq 0 ] && [ ! -s "$log" ] && [ -s "$ssh_log" ]'
check "--build-host passes ssh options and target" 'grep -q -- "-p 2222 builder@example.invalid" "$ssh_log"'
check "--build-host stages under --remote-dir and passes OCI args" \
  'grep -q -- "/var/tmp/builds/noevia-web-build-$sha-" "$ssh_log" && grep -q -- "--build-arg OCI_REVISION=$sha" "$ssh_log"'

: > "$log"; : > "$ssh_log"; rm -f "$work/remote.argv" "$work/pwned"
OCI_SOURCE="https://example.invalid/a b;touch $work/pwned" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--build-host keeps an OCI value with spaces/metacharacters as one remote argument" \
  '[ $rc -eq 0 ] && grep -qxF -- "OCI_SOURCE=https://example.invalid/a b;touch $work/pwned" "$work/remote.argv" && [ ! -e "$work/pwned" ]'

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= NOEVIA_BUILD_HOST_SSH="builder@example.invalid" NOEVIA_BUILD_HOST_SSH_OPTS="-p 2222" \
  bash "$script" "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "NOEVIA_BUILD_HOST_SSH makes remote build host the default" \
  '[ $rc -eq 0 ] && [ ! -s "$log" ] && grep -q -- "-p 2222 builder@example.invalid" "$ssh_log"'

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= NOEVIA_BUILD_HOST_SSH="builder@example.invalid" \
  bash "$script" --local-build "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--local-build explicitly overrides NOEVIA_BUILD_HOST_SSH" \
  '[ $rc -eq 0 ] && [ ! -s "$ssh_log" ] && grep -q -- "-t cowork-web:$sha" "$log"'

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid "$sha" "$work/ctx" >/dev/null 2>"$work/err"; rc=$?
check "--build-host refuses pre-consolidation gh_read secret trees" \
  '[ $rc -eq 2 ] && [ ! -s "$ssh_log" ] && grep -q "gh_read" "$work/err"'

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= bash "$script" --build-host "bad host;rm -rf /" "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--build-host rejects unsafe host strings" '[ $rc -eq 2 ] && [ ! -s "$ssh_log" ]'

: > "$log"; : > "$ssh_log"
NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir relative/path "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--remote-dir rejects non-absolute paths" '[ $rc -eq 2 ] && [ ! -s "$ssh_log" ]'

printf '{"version":"0.2.0+wrong"}\n' > "$work/versionjson"
NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid "$sha" "$work/mono" >/dev/null 2>&1; rc=$?
check "--build-host fails when remote version.json is mis-stamped" '[ $rc -ne 0 ]'
printf '{"version":"%s"}\n' "$sha" > "$work/versionjson"

# Execute build/web.Dockerfile's own release guard (the RUN that sources release-refs) under sh,
# in a directory holding the tree's release-refs, with different build args.
guard="$(awk '/^RUN set -e; \. \.\/release-refs; \\$/ { on = 1 } on { print; if ($0 !~ /\\$/) exit }' "$dockerfile" \
  | sed -e '1s/^RUN //' -e 's/\\$//')"
guard_run() { (cd "$work/ctx" && REQUIRE_RELEASE_VERSION="$1" COWORK_VERSION="$2" sh -c "$guard") >/dev/null 2>&1; }
check "guard extracted from build/web.Dockerfile" '[ -n "$guard" ]'
check "guard fails release build with no COWORK_VERSION" '! guard_run 1 ""'
check "guard fails release build with dev COWORK_VERSION" '! guard_run 1 dev'
check "guard passes release build with the tree's sha" 'guard_run 1 "$sha"'
check "guard fails a build stamped with another sha" '! guard_run 1 1234567'
check "guard leaves plain builds alone" 'guard_run 0 ""'


# sbstndalton/noevia#4205: image build verifies noevia-web-supervisor --check (test hook absent + RLIMIT_CORE=0/0 dumpable=0).
mkdir -p "$work/sup/noevia/build"
printf 'COPY rs-pins/ /pins/\nCOPY --from=web-supervisor /out/noevia-web-supervisor /usr/local/bin/noevia-web-supervisor\n' > "$work/sup/noevia/build/web.Dockerfile"
printf 'NOEVIA_SHA=%s\nNOEVIA_LAYOUT=monorepo\n' "$sha" > "$work/sup/release-refs"
printf 'web-supervisor: pair ok\nweb-supervisor: memory: RLIMIT_CORE=0/0 dumpable=0\n' > "$work/supcheck"
printf '0\n' > "$work/supcheck.rc"
: > "$log"
NOEVIA_READ_TOKEN= bash "$script" "$sha" "$work/sup" >/dev/null 2>&1; rc=$?
check "#4205: web image with noevia-web-supervisor runs the hardening/hook check and passes" \
  '[ $rc -eq 0 ] && grep -q -- "WEB_SUPERVISOR_TEST_FAIL_HARDENING=1" "$log" && grep -q -- "--entrypoint /usr/local/bin/noevia-web-supervisor" "$log"'
printf 'web-supervisor: pair ok\nweb-supervisor: memory: RLIMIT_CORE=0/0 dumpable=1\n' > "$work/supcheck"
NOEVIA_READ_TOKEN= bash "$script" "$sha" "$work/sup" >/dev/null 2>&1; rc=$?
check "#4205: dumpable=1 fails the image build" '[ $rc -ne 0 ]'
printf 'web-supervisor: pair ok\nweb-supervisor: memory: RLIMIT_CORE=0/0 dumpable=0\n' > "$work/supcheck"
printf '2\n' > "$work/supcheck.rc"
NOEVIA_READ_TOKEN= bash "$script" "$sha" "$work/sup" >/dev/null 2>&1; rc=$?
check "#4205: non-zero exit under WEB_SUPERVISOR_TEST_FAIL_HARDENING=1 (test hook compiled in) fails the image build" '[ $rc -ne 0 ]'
printf '0\n' > "$work/supcheck.rc"

# Disk-space precheck before copying the release tree to --build-host.
tree_kib="$(du -sk "$work/mono" | awk '{print $1}')"
need_kib=$(( tree_kib * 3 ))
: > "$log"; : > "$ssh_log"
FAKE_DF_AVAIL_KIB=$(( need_kib - 1 )) NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck refuses copy when free space is below 3x tree size" \
  '[ $rc -eq 2 ] && grep -q "insufficient disk space" "$work/err" && ! grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
FAKE_DF_AVAIL_KIB="$need_kib" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck allows copy when free space equals 3x tree size" \
  '[ $rc -eq 0 ] && grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
FAKE_DF_AVAIL_KIB="not-a-number" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck fails closed on unreadable df output" \
  '[ $rc -eq 2 ] && grep -q "could not determine free disk space" "$work/err" && ! grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
FAKE_DF_FAIL=1 NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck exits 2 and skips copy when df fails" \
  '[ $rc -eq 2 ] && grep -q "could not determine free disk space" "$work/err" && ! grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
FAKE_SSH_FAIL=1 NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck exits 2 and skips copy when ssh fails" \
  '[ $rc -eq 2 ] && grep -q "could not determine free disk space" "$work/err" && ! grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
FAKE_DF_AVAIL_KIB="$need_kib" FAKE_DF_SOURCE="/dev/fake disk" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck parses df output when filesystem column contains spaces" \
  '[ $rc -eq 0 ] && grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"; rm -f "$work/df.log"
mkdir -p "$work/ancestor"
FAKE_DF_LOG="$work/df.log" FAKE_DF_AVAIL_KIB="$need_kib" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir "$work/ancestor/does/not/exist" "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
check "disk-space precheck walks up to existing ancestor for missing remote-dir" \
  '[ $rc -eq 0 ] && grep -qF -- "$work/ancestor" "$work/df.log" && grep -q "tar -xf" "$ssh_log"'

: > "$log"; : > "$ssh_log"
cat > "$work/bin/du" <<'DUSHIM'
#!/usr/bin/env bash
echo "du: simulated failure" >&2
exit 1
DUSHIM
chmod +x "$work/bin/du"
FAKE_DF_AVAIL_KIB="$need_kib" NOEVIA_READ_TOKEN= bash "$script" --build-host builder@example.invalid --remote-dir /var/tmp/builds "$sha" "$work/mono" >/dev/null 2>"$work/err"; rc=$?
rm -f "$work/bin/du"
check "disk-space precheck exits 2 and skips copy when du fails" \
  '[ $rc -eq 2 ] && grep -q "could not determine size of release tree" "$work/err" && ! grep -q "tar -xf" "$ssh_log"'

echo "passed=$passes failed=$fails"
[ "$fails" -eq 0 ]
