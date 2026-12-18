#!/bin/sh
# Fixed, source-only supervisor selector. This is CMD, not ENTRYPOINT:
# code-verify's explicit native command bypasses this sandbox-only selector.
set -eu

fail() {
    printf '%s\n' "code-sandbox: $1" >&2
    exit 2
}

# Scrub loader and runtime injection variables before either supervisor branch runs.
# Keep the `case` pipeline in a top-level helper so older POSIX /bin/sh parsers
# (including macOS bash 3.2) never see an unparenthesised `case` inside `$(...)`.
_list_scrub_vars() {
    export -p | while IFS= read -r _line; do
        case "$_line" in
            ("export "*)
                _name=${_line#export }
                _name=${_name%%=*}
                case "$_name" in
                    (""|[0-9]*|*[!A-Za-z0-9_]*) continue ;;
                    (LD_*|NODE_*|PYTHON*|OPENSSL_*|SSL_*) printf '%s\n' "$_name" ;;
                esac
                ;;
        esac
    done
}

scrub_startup_env() {
    unset GCONV_PATH LOCPATH NLSPATH HOSTALIASES RES_OPTIONS GETCONF_DIR
    _vars=$(_list_scrub_vars)
    for _var in $_vars; do
        unset "$_var"
    done
    unset _vars _var
}
scrub_startup_env

case "${CODE_SANDBOX_SUPERVISOR_IMPL-node}" in
    node)
        reaper=/srv/session-reaper.py
        nondumpable=/srv/nondumpable.node
        python=/usr/bin/python3
        [ -f "$reaper" ] && [ ! -L "$reaper" ] && [ -r "$reaper" ] ||
            fail "session reaper is unavailable"
        [ -f "$nondumpable" ] && [ ! -L "$nondumpable" ] && [ -r "$nondumpable" ] ||
            fail "nondumpable addon is unavailable"
        [ -f "$python" ] && [ -x "$python" ] ||
            fail "python3 is unavailable"
        exec "$python" -I -S "$reaper" --supervise-node /usr/local/bin/node /srv/supervisor.cjs
        ;;
    rust)
        supervisor=/usr/local/libexec/noevia/code-sandbox-supervisor
        helper=/usr/local/libexec/noevia/code-sandbox-session-exec
        [ -f "$supervisor" ] && [ -x "$supervisor" ] && [ ! -L "$supervisor" ] ||
            fail "native supervisor is unavailable"
        [ -f "$helper" ] && [ -x "$helper" ] && [ ! -L "$helper" ] ||
            fail "native session helper is unavailable"
        [ "${SANDBOX_BRIDGE_IMPL:-}" = rust ] ||
            fail "native supervisor requires SANDBOX_BRIDGE_IMPL=rust"
        # Only image-reviewed harness paths are accepted. Never resolve the
        # client or operator PATH when selecting what the supervisor execs.
        case "${CODE_HARNESS_COMMAND:-}" in
            opencode|/usr/local/bin/opencode)
                harness=/usr/local/bin/opencode
                ;;
            node|/usr/local/bin/node)
                harness=/usr/local/bin/node
                ;;
            *)
                fail "native harness command is not an image-reviewed path"
                ;;
        esac
        [ -f "$harness" ] && [ -x "$harness" ] ||
            fail "native harness executable is unavailable"
        export CODE_HARNESS_COMMAND="$harness"
        /usr/local/bin/node -e 'require("/srv/sandbox-bridge-wasm.cjs").ensure()' ||
            fail "pinned sandbox bridge preflight failed"
        exec "$supervisor"
        ;;
    *)
        fail "unknown CODE_SANDBOX_SUPERVISOR_IMPL"
        ;;
esac
