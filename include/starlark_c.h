/*
 * starlark_c: Starlark (starlark-rust 0.14.3) behind a small C API.
 *
 * A script and a JSON request go in, and JSON comes out. The script's `main`
 * is called with the request's inputs, and whatever it returns comes back as
 * JSON. Calls only go from your program into this library, never back. Link
 * the static library, or load the shared one (starlark_c.dll,
 * libstarlark_c.so, libstarlark_c.dylib) from any language with a C FFI.
 *
 * Every function takes and returns UTF-8, NUL-terminated strings. Results are
 * JSON objects with "ok": true or false. On false they also have:
 *
 *   "kind"   parse | load | request | runtime | result | limit | timeout | panic
 *   "error"  the message, with a source snippet where there is one
 *
 * Values cross as plain JSON. Ints and floats stay apart (3 vs 3.0), and ints
 * are exact at any size, both ways. See README.md for the edge cases.
 *
 * Thread safety: every function can be called from any thread. A run may be
 * used by one thread at a time.
 *
 * ---------------------------------------------------------------------------
 * The Table API (Cargo feature `table`, off by default)
 *
 * Inputs named in the request's "tables" reach `main` as Table handles that
 * carry only their name. Table API calls build plans, and a Table in main's
 * result comes back as its plan, for your program to execute. The result's
 * "tables" lists JSON Pointers to the real Tables, so a hand-written dict that
 * looks like a plan can't pass for one. Plan nodes are described at the top
 * of src/api.rs.
 *
 * Scalars inside plans, and the rows slc_call passes, are tagged, because
 * plans and rows go to an engine that may read numbers as doubles:
 *
 *   null  {"bool": true}  {"int": "123"}  {"float": 1.5}  {"str": "text"}
 *
 * An int is a decimal string holding a 64-bit integer. A float is a number,
 * or "nan", "inf", "-inf".
 *
 * Every function below is exported in both builds. Without the feature, a
 * request with "tables" and every slc_call return a "request" error.
 */

#ifndef STARLARK_C_H
#define STARLARK_C_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* A finished run of a script's `main`. */
typedef struct SlcRun SlcRun;

/* "starlark_c 0.2.0; starlark 0.14.3", or "starlark_c 0.2.0 +table; ..."
 * with the Table API. Static; don't free it. */
const char *slc_version(void);

/* Parses a script without running it. Free the result with
 * slc_free_string.
 *
 *   {"ok": true,
 *    "main": {"params": [{"name", "kind": "normal" | "args" | "kwargs",
 *                         "type": annotation text or null, "default": bool}],
 *             "returns": annotation text or null}
 *            or null when there is no top-level main (a library),
 *    "loads": ["lib:name", ...],
 *    "size": tokens, not counting comments, docstrings and layout,
 *    "literals": cells in table(...) literals (Table API only)} */
char *slc_check(const char *source);

/* Runs a script's `main` and returns the result. Never returns NULL. Free
 * the result with slc_free_string. request_json:
 *
 *   {"inputs": {"x": {"a": 2}, "rate": 1.5},
 *    "tables": ["orders"],                         (Table API only)
 *    "libs":   {"lib:name": "source", ...},
 *    "limits": {"ticks": 10000000, "heap_bytes": 268435456,
 *               "call_depth": 200, "timeout_ms": 10000},
 *    "strict": false}
 *
 * Inputs are passed to main by name. A JSON int becomes a float where main's
 * annotation asks for one: `float`, `float | None`, `list[float]`,
 * `dict[str, float]`, nested to any depth. Every key is optional; the limits
 * shown are the defaults. A tick is one function call or one loop iteration.
 * With "strict": true, NaN, inf and int dict keys in main's result are
 * "result" errors instead of null and strings.
 *
 *   {"ok": true, "value": whatever main returned,
 *    "log": print() output, "ticks": n,
 *    "tables": ["/slot", ...], "ops": Table API calls,
 *    "functions": map_rows functions}           (these three: Table API only)
 *
 * "log" and "ticks" (and "ops", "functions") are there on failure too. */
char *slc_eval(const char *source, const char *request_json);

/* Like slc_eval, but keeps the run, so the map_rows functions it registered
 * stay callable with slc_call. Never returns NULL. Free it with slc_free. */
SlcRun *slc_run(const char *source, const char *request_json);

/* The run's result, as slc_eval would return it. Owned by the run: valid
 * until slc_free. */
const char *slc_result(const SlcRun *run);

/* Table API: calls map_rows function fn_id (the "fn" of a map_rows plan node)
 * on one row, a JSON object from column name to tagged scalar, in column
 * order. Free the result with slc_free_string.
 *
 *   {"ok": true, "row": {"column": scalar, ...} or null to drop the row,
 *    "log": print() output} */
char *slc_call(const SlcRun *run, uint32_t fn_id, const char *row_json);

/* Frees a run. NULL is ignored. */
void slc_free(SlcRun *run);

/* Frees a string from slc_check, slc_eval or slc_call. NULL is ignored. */
void slc_free_string(char *s);

#ifdef __cplusplus
}
#endif

#endif /* STARLARK_C_H */
