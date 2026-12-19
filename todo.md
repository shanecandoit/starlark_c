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

- [x] Commit and push the 0.2.0 implementation and CI fixes
- [x] Watch the first CI runs ([latest initial run](https://github.com/shanecandoit/starlark_c/actions/runs/50408808745)).
      Rust tests passed on all three platforms and the Rust 1.88 check passed.
      The C smoke tests failed at the static link. Cargo's colored output
      appended an ANSI reset to the last native library flag (`-lc`, `-lm`,
      `-lsynchronization`).
- [x] Fix the smoke test's platform-specific linker flags and exercise the
      LuaJIT example in CI.
- [x] Confirm a [green CI run](https://github.com/shanecandoit/starlark_c/actions/runs/50416557189),
      including the static and shared C smoke tests, Python, LuaJIT and both
      feature configurations on Linux, macOS and Windows/MSYS2.
- [x] Tag [v0.2.0](https://github.com/shanecandoit/starlark_c/tree/v0.2.0)
      at the tested commit (`18dd530`) and push the tag.

## Next

- [x] Run the README's LuaJIT example (using TestBenchGui's LuaJIT build).
      Keep it runnable from `examples/lua/starlark_c.lua` and `tests/smoke.sh`.
- [x] Remove the default `lto = true` and document the explicit opt-in. With
      Rust 1.91, MinGW and `table`, the DLL went from 10.9 MiB to 7.2 MiB
      with LTO. The LTO build took 1m54s with cached dependencies.
- [x] Reject over-nested Table plans and expressions, and truncate logs on
      UTF-8 character boundaries. Cover these cases with regression tests.
- [ ] Bound the total size of generated plans and results. Repeated joins or
      shared container values can produce huge JSON trees even at shallow
      nesting depths, and the Table API's JSON allocations live outside the
      Starlark heap limit.
- [ ] Cap library dependency depth and exercise more failure paths, such as
      deep `load()` chains and concurrent evaluations.
- [ ] Publish prebuilt release archives containing the C header and the
      shared library (and static library for C hosts), for each supported
      platform and feature configuration.

## In TestBench (not this repo)

- [x] After the tag: update and commit the submodule pointer in TestBenchGui.
      `.gitmodules` and the original submodule pointer are already committed.
- [x] Drop the `vendor/*/target/` line from `.gitignore`: git never looks
      inside a submodule from the outer repo
- [x] Correct spec.md §16 and measure the MinGW Table API build with LTO
      disabled. Rebuilding release dependencies took 4m23s, and the static C
      smoke executable was 12.0 MiB (11.9 MiB larger than a minimal C program).
      Measure the actual TestBench executable once it links the library.
- [x] Consider `ffi.load` on the shared library. Keep static linking in
      TestBench to meet its single-executable packaging requirement.
- [ ] When TestBench's CMake links the library, add a ctest there
