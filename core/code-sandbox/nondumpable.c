/* Tiny Node-API v1 addon that sets PR_SET_DUMPABLE=0 inside Node after execve().
 *
 * Linux unconditionally resets dumpability to 1 on non-setuid execve(), so setting
 * PR_SET_DUMPABLE=0 in the parent guardian before spawning Node does not protect
 * `/proc/<node_pid>/environ` or `/proc/<node_pid>/fd` from same-UID tasks (#4195).
 * Loading this addon inside supervisor.cjs calls prctl(PR_SET_DUMPABLE, 0UL) directly
 * in the long-lived Node process, throws a JS error via napi_throw_error() if either
 * PR_SET_DUMPABLE or PR_GET_DUMPABLE fails, and exports `{ dumpable: 0 }` read back
 * from PR_GET_DUMPABLE so the caller verifies the actual kernel state.
 *
 * Zero external headers or npm packages; uses ABI-stable Node-API v1 symbols
 * supported across all Node.js 12+ releases.
 */
#include <stdint.h>
#include <sys/prctl.h>

typedef struct napi_env__* napi_env;
typedef struct napi_value__* napi_value;
typedef int napi_status;
#define NAPI_OK 0

extern napi_status napi_throw_error(napi_env env, const char* code, const char* msg);
extern napi_status napi_create_int32(napi_env env, int32_t value, napi_value* result);
extern napi_status napi_set_named_property(
    napi_env env,
    napi_value object,
    const char* utf8name,
    napi_value value
);

__attribute__((visibility("default")))
napi_value napi_register_module_v1(napi_env env, napi_value exports) {
    if (prctl(PR_SET_DUMPABLE, 0UL, 0UL, 0UL, 0UL) != 0) {
        (void)napi_throw_error(env, "ENONDUMPABLE", "prctl(PR_SET_DUMPABLE, 0) failed");
        return (napi_value)0;
    }
    int dumpable = prctl(PR_GET_DUMPABLE, 0UL, 0UL, 0UL, 0UL);
    if (dumpable != 0) {
        (void)napi_throw_error(env, "ENONDUMPABLE", "prctl(PR_GET_DUMPABLE) did not return 0");
        return (napi_value)0;
    }
    napi_value val = (napi_value)0;
    if (napi_create_int32(env, (int32_t)dumpable, &val) != NAPI_OK ||
        napi_set_named_property(env, exports, "dumpable", val) != NAPI_OK) {
        (void)napi_throw_error(env, "ENONDUMPABLE", "failed to export dumpable verification state");
        return (napi_value)0;
    }
    return exports;
}
