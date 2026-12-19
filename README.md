# starlark_c

A small, C-friendly wrapper around [starlark-rust](https://github.com/facebook/starlark-rust).
You can run Starlark scripts from Python, C, C++, LuaJIT, or any language that
can call C functions, without writing any Rust yourself.

A script and a JSON request go in, and JSON comes out:

```
script:   def main(x): return {"total": x["a"] + 1.5, "tags": ["p", "q"]}
request:  {"inputs": {"x": {"a": 2}}}
result:   {"ok": true, "value": {"total": 3.5, "tags": ["p", "q"]}, "log": "", "ticks": 0}
```

---

## Quick start

```sh
cargo build --release
```

That builds a shared library, which most languages can load directly, and a
static library for linking into a C program (see [Building](#building) for
the file names). The examples below load the shared one.

**Python**, with [examples/python/starlark_c.py](examples/python/starlark_c.py)
(copy it into your project; it only needs `ctypes`):

```python
from starlark_c import Starlark

sl = Starlark("target/release/libstarlark_c.so")  # starlark_c.dll, libstarlark_c.dylib
result = sl.eval("def main(x):\n    return x * 2\n", {"x": 21})
# {'ok': True, 'value': 42, 'log': '', 'ticks': 0}
```

**C**, with [include/starlark_c.h](include/starlark_c.h):

```c
char *result = slc_eval("def main(x):\n    return x * 2\n", "{\"inputs\": {\"x\": 21}}");
/* {"ok":true,"value":42,"log":"","ticks":0} */
slc_free_string(result);
```

**LuaJIT**:

```lua
local ffi = require("ffi")
ffi.cdef[[
char *slc_eval(const char *source, const char *request_json);
void slc_free_string(char *s);
]]
local slc = ffi.load("starlark_c")  -- on the library search path, or a full path
local p = slc.slc_eval("def main(x):\n    return x * 2\n", '{"inputs": {"x": 21}}')
local result = ffi.string(p)  -- {"ok":true,"value":42,"log":"","ticks":0}
slc.slc_free_string(p)
```

Run [examples/lua/starlark_c.lua](examples/lua/starlark_c.lua) with the path to
the shared library to try this from the command line.

---

## Why this exists

**Why Starlark?** Starlark is a small language that looks like Python. It was
built to be safe to run when you don't trust the code:

- It can't touch files, the network, the clock, or random numbers, so the
  same script with the same inputs always gives the same answer.
- starlark-rust has built-in limits on steps, memory and call depth, and it can
  be stopped from outside, so a script that loops forever or eats memory gets
  stopped.
- People already know how to write it, because it reads like Python.

**Why a wrapper?** The best Starlark implementation is written in Rust, and it
has no C API. This crate is the bridge. It turns a Rust library into a shared
and a static library with plain `extern "C"` functions, so other languages
can load it, and a C project can link it like any other library.

**Why strings and JSON?** They are the easiest thing to pass across a C
boundary. No structs need to line up, and no callbacks go from Rust back into
your code. Your program asks and the library answers. That's all.

---

## The C API

The full API is in [include/starlark_c.h](include/starlark_c.h).

| Function | What it does | Free the result with |
|---|---|---|
| `slc_version()` | The version string, e.g. `"starlark_c 0.2.0; starlark 0.14.3"` | nothing (it's static) |
| `slc_check(source)` | Parses a script **without running it**. Reports `main`'s parameters, which libraries it loads, and its size | `slc_free_string` |
| `slc_eval(source, request_json)` | Runs the script's `main` and returns the result. Never returns NULL | `slc_free_string` |
| `slc_run(source, request_json)` | Like `slc_eval`, but keeps the run (for the Table API's `map_rows`) | `slc_free` |
| `slc_result(run)` | The result of a run | nothing (the run owns it) |
| `slc_call(run, fn_id, row_json)` | Table API: calls one `map_rows` function on one row | `slc_free_string` |
| `slc_free(run)` / `slc_free_string(s)` | Free memory. Passing NULL is fine | |

### A tiny example

```c
#include <stdio.h>
#include "starlark_c.h"

int main(void) {
    const char *code =
        "def main(prices: list, rate: float):\n"
        "    total = 0\n"
        "    for p in prices:\n"
        "        total += p\n"
        "    return {\"total\": total * rate, \"n\": len(prices)}\n";

    char *result = slc_eval(code, "{\"inputs\": {\"prices\": [3, 4.5], \"rate\": 2}}");
    printf("%s\n", result);   /* {"ok":true,"value":{"total":15.0,"n":2},"log":"","ticks":2} */
    slc_free_string(result);
    return 0;
}
```

### The request

Every key is optional, and any other key is an error:

```json
{
  "inputs": {"prices": [3, 4.5], "rate": 2},
  "libs":   {"lib:helpers": "def double(x):\n    return x * 2\n"},
  "limits": {"ticks": 10000000, "heap_bytes": 268435456, "call_depth": 200, "timeout_ms": 10000},
  "strict": false
}
```

- **inputs** are passed to `main` by name, as plain JSON. Objects become
  dicts, arrays become lists, and key order is kept.
- **libs** holds the source code for every library the script loads with
  `load("lib:helpers", "double")`. The library never reads files, so your
  program supplies the source.
- **limits** overrides the defaults below.
- **strict**: `true` makes NaN, infinity and int dict keys in the result
  errors (`"kind": "result"`) instead of `null` and strings. Use it when a
  quiet `null` would hide a bug.

### The result

```json
{"ok": true, "value": "whatever main returned", "log": "print() output", "ticks": 42}
```

`value` is exactly what `main` returned, as JSON. `log` and `ticks` are there
on failure too, so you can see how far the script got.

### JSON and Starlark values

Going in:

- Ints and floats stay apart: `3` is an int, and `3.0` and `1e2` are floats.
- Ints are exact at any size: `1180591620717411303424` arrives as `1 << 70`.
- A JSON int becomes a float where `main`'s annotation asks for one. Many
  JSON writers (Lua's, JavaScript's) write `100.0` as `100`, and Starlark won't
  pass an int where `float` is declared. The annotations that count are
  `float`, `float | None`, `list[float]` and `dict[str, float]`, nested to any
  depth (`dict[str, list[float]]`). Other ints stay ints.
- `**kwargs` gets the same treatment, but note that starlark-rust checks a
  `**kwargs` annotation against the whole dict, so it's written
  `**kw: dict[str, float]`, not `**kw: float` as in Python.
- A number too big for a float (`1e400`) is a `request` error.

Coming out:

| Starlark | JSON |
|---|---|
| `None`, `True`, `"text"` | `null`, `true`, `"text"` |
| int | a number, exact at any size (`1 << 70` stays exact) |
| float | a number, always with a `.0` or exponent; **NaN and inf become `null`** (errors with `strict`) |
| list, tuple | an array |
| dict | an object; **int keys become strings** (`{1: 2}` → `{"1": 2}`; errors with `strict`), other keys are an error |
| struct | an object |
| anything else (a function, a range) | an error |

Results may nest at most 100 JSON arrays and objects deep, including Table
plans when enabled. A deeper result, or one
that contains itself, is an error. So is a dict with both `1` and `"1"` as
keys, which would be one key in JSON.

When a result can't be converted, the error names where, as a
[JSON Pointer](https://www.rfc-editor.org/rfc/rfc6901):
``main's result has a value of type `function` at "/f/0", which JSON can't hold``.

### Errors

Script errors come back as JSON:

```json
{"ok": false, "kind": "parse", "error": "...message with a source snippet...", "log": "", "ticks": 0}
```

| `kind` | Meaning |
|---|---|
| `parse` | The script (or a library) has a syntax error |
| `load` | A `load()` names a library that wasn't in `libs`, or libraries load each other in a loop |
| `request` | Your request is wrong: bad JSON, an unknown key, a NULL pointer, text that isn't UTF-8 |
| `runtime` | The script raised an error, has no `main`, or `main`'s parameters don't match the inputs |
| `result` | `main` returned something JSON can't hold |
| `limit` | The script ran out of ticks (see limits) |
| `timeout` | The script ran longer than `timeout_ms` |
| `panic` | A bug inside this library. It's caught at the boundary and reported instead of crashing |

---

## The Table API (optional)

Build with `--features table` to get it. Here, a script doesn't work on rows
of data. Instead it describes what to do with the data,
like a recipe, and your program follows the recipe:

```python
def main(orders: Table, min_amount: float) -> dict:
    big = orders.filter(col("amount").ge(min_amount)).select("order_id", "customer", "amount")
    by_cust = big.group_by("customer").agg(total = col("amount").sum(), n = count())
    return {"big_orders": big, "by_customer": by_cust}
```

`orders` here is not the real data. It's a handle with a name. Each call like
`filter` or `group_by` adds a step to a plan, and a Table in `main`'s result
comes back as its plan. Your program runs those plans against the real tables.
The Starlark side never copies your data, and the data can stay in whatever
form your program already uses.

### Request and result

The request's `tables` names the inputs that arrive as Table handles:

```json
{"tables": ["orders"], "inputs": {"min_amount": 100}}
```

The result has three more keys:

```json
{
  "ok": true,
  "value": {
    "big_orders":  {"op": "select", "input": {"op": "filter", ...}, ...},
    "by_customer": {"op": "group_by", ...}
  },
  "tables": ["/big_orders", "/by_customer"],
  "log": "",
  "ticks": 9,
  "ops": 9,
  "functions": 0
}
```

- **tables**: JSON Pointers to the Tables in `value`. `""` means `value` is
  itself a Table. Check it before you execute a plan: a hand-written dict that
  looks like a plan isn't listed.
- **ops**: how many Table API calls the run made.
- **functions**: how many `map_rows` functions `slc_call` can call.

The plan format is described at the top of [src/api.rs](src/api.rs).

### Tagged scalars inside plans

Values inside plans (`lit(...)`, `table(...)` cells) and the rows `slc_call`
passes are tagged, because they go to an engine that may read numbers as
doubles:

```
null    {"bool": true}    {"int": "123"}    {"float": 1.5}    {"str": "text"}
```

Ints travel as **decimal strings** and hold the full 64-bit range. A float can
also be `"nan"`, `"inf"` or `"-inf"`. The rest of the API uses plain JSON.

### `map_rows`: the one per-row escape hatch

Sometimes a plan step can't be written with the Table API. `table.map_rows(fn)`
lets the script hand over a plain Starlark function that runs once per row.
The plan gets a `{"op": "map_rows", "fn": 0}` node, and your program calls it
for each row, on a run from `slc_run`:

```c
char *out = slc_call(run, 0, "{\"id\": {\"int\": \"1\"}, \"amount\": {\"float\": 150.0}}");
/* {"ok":true,"row":{"id":{"int":"1"},"big":{"bool":true}},"log":""} */
slc_free_string(out);
```

The function returns a new row, or `None` to drop the row. The functions stay
callable until you `slc_free` the run. This is slow compared with plan steps,
so use it only when you need it.

### What's in it

- Expressions: `col`, `lit`, `when(...).then(...).otherwise(...)`, `+ - * / // %`,
  `&` `|` `~`, plus `.str.*` and `.dt.*` helpers.
- **Comparisons are methods**, `.eq .ne .lt .le .gt .ge`, not `==` or `>=`.
  Starlark's comparison operators always return True or False, so they can't
  build an expression. Using one gives an error that explains this.
- Aggregations are methods too, `.sum() .mean() .min() .max() .n_unique() .first() .last()`,
  plus `count()`. This way they don't hide Starlark's built-in `min` and `max`.
- Table steps: `filter select with_columns rename drop sort limit unique join group_by(...).agg(...) concat map_rows`.
- `table(name=[...], ...)` makes a small table inline, and `sql(query, t=table)`
  runs a SQLite query.
- `slc_check` also reports **`literals`**: how many values are written directly
  inside `table(...)` calls. Hard-coded answers show up here.

---

## Defaults

### Limits (per evaluation)

| Limit | Default | What it stops |
|---|---|---|
| `ticks` | 10,000,000 | Endless loops. A tick is one function call or one loop iteration |
| `heap_bytes` | 256 MiB | Scripts that allocate too much memory |
| `call_depth` | 200 | Runaway recursion |
| `timeout_ms` | 10,000 (10 s) | Scripts that are simply too slow |

Each evaluation gets a fresh set of limits: every library load, the run of
`main`, and every `slc_call`. starlark-rust calls its limits "best effort", so
if you run code you really don't trust, also run it in a separate process.

### Language

- Standard Starlark, plus **type annotations**, **`load()`**, and **f-strings**.
- Extra built-ins: `struct`, `print`, `json`, `map`, `filter`, typing helpers,
  and `partial`.
- Nothing that breaks determinism: no time, randomness, files or network.
- `print()` output is collected into `"log"`, capped at 64 KiB.

### Metrics

- **`ticks`**: how much Starlark work the run did.
- **`size`** (from `slc_check`): the number of tokens in the script, not
  counting comments, docstrings or whitespace.

### Safety and threads

- **Panics never cross into C.** Every entry point catches them and returns
  `"kind": "panic"`. The release profile keeps `panic = "unwind"` so this works.
- **Threads:** any function can be called from any thread, but use each run
  from only one thread at a time.

---

## Building

You need Rust 1.88 or newer.

```sh
cargo build --release                    # the general library
cargo build --release --features table   # with the Table API
```

This builds both libraries in `target/release/`:

| Platform | Shared library | Static library |
|---|---|---|
| Linux | `libstarlark_c.so` | `libstarlark_c.a` |
| macOS | `libstarlark_c.dylib` | `libstarlark_c.a` |
| Windows, MSVC | `starlark_c.dll`, import library `starlark_c.dll.lib` | `starlark_c.lib` |
| Windows, MinGW | `starlark_c.dll`, import library `libstarlark_c.dll.a` | `libstarlark_c.a` |

For Windows with MinGW (GCC), build the GNU target, into
`target/x86_64-pc-windows-gnu/release/`:

```sh
cargo build --release --target x86_64-pc-windows-gnu
```

The default release profile builds the shared and static libraries together.
For optional whole-program link-time optimization (LTO), build a single
crate type and enable LTO explicitly:

```sh
CARGO_PROFILE_RELEASE_LTO=true cargo rustc --release --lib --crate-type cdylib
# or --crate-type staticlib (add --features table if needed)
```

On Windows/MinGW with the Table API, a measurement with cached dependencies
on Rust 1.91 reduced the DLL from 10.9 MiB to 7.2 MiB. The LTO link and crate
build took about 1 minute 54 seconds. Build times and sizes vary by platform.

### Using the shared library

Load it at run time (Python's `ctypes`, LuaJIT's `ffi.load`, Node's `koffi`,
`dlopen`, `LoadLibrary`), or link a C program against it: `-lstarlark_c`, or
the import library on Windows. It exports only the `slc_*` functions, and it
needs no other libraries. Ship it next to your program: on Linux and macOS,
also give the program an rpath (`-Wl,-rpath,<dir>`) or put the library on
the loader's search path.

### Linking the static library

Add `include/` to your include path, link the static library, and link the
system libraries that Rust's standard library needs. Cargo will list those for
you:

```sh
cargo rustc --release --lib -- --print native-static-libs
```

Add the libraries it prints to your link line. With MinGW, leave out
`-lwindows.0.52.0`: that import library sits inside a crate's folder, and
MinGW's own system libraries cover it. If your MinGW lacks
`libsynchronization.a`, use `-lmincore` in its place. The C compiler adds the
C runtime on Linux and libSystem (including math) on macOS, so those do not
need explicit `-lc`, `-lSystem` or macOS `-lm` flags. [tests/smoke.sh](tests/smoke.sh)
handles these cases.

**From LuaJIT, statically linked:** copy the declarations from `starlark_c.h`
into an `ffi.cdef` and call them through `ffi.C`. The functions have to be
exported from the executable for this to work: on Windows use a `.def` file,
and on Linux an export list.

---

## Testing

```sh
cargo test                           # the general API
cargo test --features table          # the general API and the Table API
tests/smoke.sh                       # C, both libraries, Python and LuaJIT
tests/smoke.sh --features table
```

- [tests/eval.rs](tests/eval.rs) covers the general API: JSON in and out, the
  edge cases above, errors, limits, timeouts, libraries and determinism.
- [tests/table.rs](tests/table.rs) covers the Table API: plans, `tables`,
  tagged scalars and `map_rows`.
- [tests/smoke.sh](tests/smoke.sh) builds the release libraries and links
  [tests/smoke.c](tests/smoke.c), a real C program, against each of them. It
  also runs the Python and LuaJIT examples on the shared library when their
  interpreters are installed (Python 3.8 or newer). Set `LUAJIT` to the path
  of a LuaJIT executable if it is outside your PATH. It's the only test that
  reads the header. It runs on Linux,
  macOS, and Windows with MinGW (from Git Bash or MSYS2), and needs a C
  compiler (`$CC`, `cc`, `gcc` or `clang`).

[CI](.github/workflows/ci.yml) runs all of these on Linux, macOS and Windows,
and checks that the crate builds with Rust 1.88.

---

## Versions

`starlark` (the crate name of starlark-rust) and `starlark_syntax` are pinned
to exact versions (`=0.14.3` and `=0.14.2`), and `Cargo.lock` pins everything
else. Upgrade the two together, because starlark 0.14.3 requires exactly
starlark_syntax 0.14.2. The version string from `slc_version()` includes this
crate's version, its features, and starlark's version, so it can be stored as
part of a cache key.

---

## Files

| Path | What's in it |
|---|---|
| [include/starlark_c.h](include/starlark_c.h) | The C header, the full API reference |
| [src/lib.rs](src/lib.rs) | The C functions, limits, running scripts, and catching panics |
| [src/json.rs](src/json.rs) | JSON inputs as Starlark values, and `main`'s result as JSON |
| [src/check.rs](src/check.rs) | Checking a script without running it: `main`'s signature, `size`, `literals`; reading `main`'s annotations for its inputs |
| [src/api.rs](src/api.rs) | The Table API that scripts see, and the plan format (feature `table`) |
| [src/scalar.rs](src/scalar.rs) | Tagged scalars inside plans and rows (feature `table`) |
| [tests/](tests/) | Rust tests of the C API, and a C smoke test |
| [examples/python/starlark_c.py](examples/python/starlark_c.py) | The shared library from Python, with `ctypes` |
| [examples/lua/starlark_c.lua](examples/lua/starlark_c.lua) | The shared library from LuaJIT, with `ffi` |
| [.github/workflows/ci.yml](.github/workflows/ci.yml) | CI: tests on Linux, macOS and Windows |
| [todo.md](todo.md) | The 0.2.0 work list |

## License

[Apache-2.0](LICENSE), the same license as starlark-rust.
