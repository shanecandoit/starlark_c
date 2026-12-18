# starlark_c 0.2.0: script + JSON in, JSON out

The general library takes a script and a JSON request and returns JSON. The
Table API is an optional Cargo feature, `table`.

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

## Release

- [ ] Commit and push
- [ ] Watch the first CI run. These have only run on Windows so far:
      - smoke.sh on Linux and macOS: the rpath for the shared library, and
        clang with `-pedantic -Werror`
      - the Windows job: MSYS2's UCRT64 GCC building `x86_64-pc-windows-gnu`
      - the `msrv` job on Rust 1.88
- [ ] Tag `v0.2.0` once CI passes

## Next

- [ ] Run the README's LuaJIT example. It hasn't been run: there was no
      LuaJIT on the machine.
- [ ] LTO: `cargo build` skips it, because Cargo runs LTO only when every crate
      type allows it and `rlib` doesn't. Drop `lto = true`, or move the tests
      into the crate so it needs no `rlib`, and measure what LTO buys.

## In TestBench (not this repo)

- [ ] After the tag: `git add vendor/starlark_c` in TestBenchGui, then commit
      `.gitmodules`, the submodule, `spec.md` and `.gitignore`
- [ ] Drop the `vendor/*/target/` line from `.gitignore`: git never looks
      inside a submodule from the outer repo
- [ ] spec.md §16 says the release build uses link-time optimization (about
      5 minutes, about 8.6 MB). `cargo build` doesn't run LTO (see Next), so
      fix that line and measure again
- [ ] Consider `ffi.load` on the shared library instead of exporting `slc_*`
      from the executable: no `.def` file or `exports.list` entries needed
- [ ] When TestBench's CMake links the library, add a ctest there
