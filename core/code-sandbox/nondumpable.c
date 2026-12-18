/* Tiny Node-API v1 addon that sets PR_SET_DUMPABLE=0 inside Node after execve().
 *
 * Linux unconditionally resets dumpability to 1 on non-setuid execve(), so setting
 * PR_SET_DUMPABLE=0 in the parent guardian before spawning Node does not protect
 * `/proc/<node_pid>/environ` or `/proc/<node_pid>/fd` from same-UID tasks (#4195).
 * Loading this addon inside supervisor.cjs calls prctl(PR_SET_DUMPABLE, 0) directly
 * in the long-lived Node process and fails closed if PR_GET_DUMPABLE != 0.
 *
 * Zero external headers or npm packages; uses the ABI-stable napi_register_module_v1
 * entry point supported across all Node.js 12+ releases.
 */
#include <sys/prctl.h>

typedef struct napi_env__* napi_env;
typedef struct napi_value__* napi_value;

__attribute__((visibility("default")))
napi_value napi_register_module_v1(napi_env env, napi_value exports) {
    (void)env;
    if (prctl(PR_SET_DUMPABLE, 0, 0, 0, 0) != 0) {
        return (napi_value)0;
    }
    if (prctl(PR_GET_DUMPABLE, 0, 0, 0, 0) != 0) {
        return (napi_value)0;
    }
    return exports;
}
