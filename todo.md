# starlark_c 0.2.0: script + JSON in, JSON out

The general library takes a script and a JSON request and returns JSON. The
Table API that TestBench uses becomes an optional Cargo feature, `table`.

## Decisions for v1

- `main` gets plain JSON inputs and returns any JSON value. No tags.
- A JSON int passed to a parameter annotated exactly `float` becomes a float.
  Other ints stay ints. Turning every int into a float would break `int`
  parameters, `range(n)` and indexing.
- NaN and inf in the result become `null`. A strict flag can come later.
- Tuples become arrays and structs become objects.
- Int dict keys become strings (`{1: 2}` → `{"1": 2}`). Other non-string keys
  are an error.
- Results nested more than 100 lists or dicts deep (or that contain
  themselves) are an error. That stays under JSON parsers' limits (serde_json
  reads 127 levels) and keeps serialization from overflowing the stack.
- One `ok`/`value`/`log` result object for every language.
- Prefix `wb_sl_` → `slc_`, `WbRun` → `SlcRun`.
- `table` is off by default. TestBench builds with `--features table`.

## 1. Cargo.toml

- [x] Version 0.2.0
- [x] Remove the LuaJIT wording from the comment
- [x] Say that `starlark` is the starlark-rust crate
- [x] `[features] table = []`, off by default

## 2. Core: plain JSON

- [x] Inputs: `heap.alloc(&serde_json::Value)`, passed to `main` by name
- [x] Int → float for parameters annotated `float` (check.rs reads the annotations)
- [x] Reject unknown request keys (catches `"input"` for `"inputs"`)
- [x] The request must be a JSON object
- [x] Result: `{"ok", "value", "log", "ticks"}`; errors: `{"ok", "kind", "error", "log", "ticks"}`
- [x] New src/json.rs: walks the result itself (one stack frame per level; errors name a path)
- [x] Error kind `result` now means "main returned something JSON can't hold" and gives a JSON Pointer path
- [x] `globals()` moves to lib.rs; the Table API is added only with the feature

## 3. Table feature

- [x] `#[cfg(feature = "table")]` on api.rs and scalar.rs
- [x] Request key `"tables": ["orders"]` names the inputs that arrive as Table handles
- [x] A name in both `inputs` and `tables`, or twice in `tables`, is a request error
- [x] Without the feature, a `tables` key is a request error that names the feature
- [x] Tables come back as their plans, wherever they are in the result
- [x] `"tables"` in the result lists JSON Pointers to the real Tables (`""` for a bare Table)
- [x] `"ops"` and `"functions"` only with the feature
- [x] `literals` in `slc_check` only with the feature
- [x] `slc_call` without the feature returns a request error
- [x] Tags stay only inside plans (`lit`, `table(...)` cells) and `slc_call` rows

## 4. C API

- [x] Rename every function to `slc_`
- [x] Add `slc_eval(source, request_json)`: one call, one string, free with `slc_free_string`
- [x] Export every function in both builds, so there is one header
- [x] `slc_version()` names the features: `starlark_c 0.2.0 +table; starlark 0.14.3`

## 5. Tests

- [x] tests/common/mod.rs: shared helpers
- [x] tests/eval.rs (both builds): round trip, 3 vs 3.0, 2^70, key order, int→float,
      `int` still rejects `100.0`, NaN → null, tuple, struct, int keys, bad keys,
      functions, deep nesting, self-reference, limits, timeout, log, libs, bad requests
- [x] tests/table.rs (feature): the old c_api.rs on the new request/result shape,
      plus: a hand-written plan dict isn't listed in `tables`, name clashes
- [x] Run `cargo test` and `cargo test --features table`

## 6. smoke.sh and smoke.c

- [x] smoke.c: one `slc_eval` with plain JSON, one `slc_run` + `slc_call`, one parse error
- [x] smoke.sh: build with `--features table`
- [ ] smoke.sh: get the system libraries from `cargo rustc --print native-static-libs`
      (careful: it prints nothing when cargo thinks the build is fresh)
- [ ] smoke.sh: use the machine's own target on Linux and macOS
- [x] smoke.sh: `-std=c99 -pedantic -Werror`, and compile the header as C++
- [ ] When TestBench's CMake links the library, add a ctest there too

## 7. Docs

- [x] include/starlark_c.h: the general API first, then a Table section
- [x] README.md: lead with script + JSON; Table API as an optional section; JSON edge cases
- [ ] TestBench spec.md §5.1: new request/result shape; tags only in plans and `map_rows` rows

## Later

- [ ] Strict flag: NaN/inf and non-string keys as errors instead of `null` and strings
- [ ] Ints beyond 64 bits as inputs: they arrive as floats today (starlark-rust
      tries `as_f64` before its big-int branch). Pass them exactly.
- [ ] Int → float inside `list[float]` and `dict[str, float]` parameters
- [ ] Before a public release: LICENSE (starlark-rust is Apache-2.0), move out of `vendor/`
