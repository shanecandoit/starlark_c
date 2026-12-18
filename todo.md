# starlark_c 0.2.0: script + JSON in, JSON out

The general library takes a script and a JSON request and returns JSON. The
Table API becomes an optional Cargo feature, `table`.

## Decisions for v1

- `main` gets plain JSON inputs and returns any JSON value. No tags.
- A JSON int becomes a float where main's annotation asks for one (`float`,
  `float | None`, `list[float]`, `dict[str, float]`, nested). Other ints stay
  ints. Turning every int into a float would break `int` parameters,
  `range(n)` and indexing.
- NaN and inf in the result become `null`. `"strict": true` makes them errors.
- Tuples become arrays and structs become objects.
- Int dict keys become strings (`{1: 2}` → `{"1": 2}`), except with `strict`,
  or when the string is a key too. Other non-string keys are an error.
- Results nested more than 100 lists or dicts deep (or that contain
  themselves) are an error. That stays under JSON parsers' limits (serde_json
  reads 127 levels) and keeps serialization from overflowing the stack.
- One `ok`/`value`/`log` result object for every language.
- Prefix `wb_sl_` → `slc_`, `WbRun` → `SlcRun`.
- `table` is off by default.
- Both a shared library (cdylib) and a static library. The shared one is the
  easy path for Python, Node and LuaJIT, and needs no system libraries listed.

## 1. Cargo.toml

- [x] Version 0.2.0
- [x] Remove the LuaJIT wording from the comment
- [x] Say that `starlark` is the starlark-rust crate
- [x] `[features] table = []`, off by default
- [x] `cdylib` next to `staticlib` and `rlib`
- [x] `license`, `repository`, `description`, `keywords`, `categories`
- [x] `rust-version` 1.88, not 1.85: home 0.5.12 and postcard 1.2.0 in
      Cargo.lock need 1.88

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
- [x] smoke.sh: get the system libraries from `cargo rustc --print native-static-libs`
      (saved for runs where cargo doesn't print them; cargo 1.91 does)
- [x] smoke.sh: use the machine's own target on Linux and macOS
- [x] smoke.sh: `-std=c99 -pedantic -Werror`, and compile the header as C++
- [x] smoke.sh: link the shared library too, and run the Python example
- [x] smoke.c: works with and without `table`; smoke.sh takes Cargo flags

## 7. Docs

- [x] include/starlark_c.h: the general API first, then a Table section
- [x] README.md: lead with script + JSON; Table API as an optional section; JSON edge cases
- [x] README.md: quick start for Python, C and LuaJIT with the shared library
- [x] examples/python/starlark_c.py: the shared library from `ctypes`

## 8. Release

- [x] LICENSE: Apache-2.0, like starlark-rust
- [x] CI: `cargo test` with and without `table`, and smoke.sh, on Linux, macOS
      and Windows (MinGW); `cargo check` on Rust 1.88
- [x] .gitattributes: `*.sh` keeps LF, so bash runs it from a Windows checkout
- [ ] Commit, push, see CI pass, then tag `v0.2.0`

## Later

- [x] Strict flag: NaN/inf and int keys as errors instead of `null` and strings
- [x] Ints beyond 64 bits as inputs: json.rs converts inputs itself, so they
      stay exact (starlark-rust's own conversion tries `as_f64` first)
- [x] Int → float inside `list[float]` and `dict[str, float]` parameters
- [x] LICENSE; the library is its own repo now
- [ ] LTO: `cargo build` skips it, because Cargo runs LTO only when every crate
      type allows it and `rlib` doesn't. Drop `lto = true`, or move the tests
      into the crate so it needs no `rlib`, and measure what LTO buys.
