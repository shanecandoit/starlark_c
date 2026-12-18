#!/bin/sh
# Builds the static library with the Table API, links tests/smoke.c against
# it with gcc, and runs it: the same link a host program will do. This is the
# only test that reads include/starlark_c.h; `cargo test` goes through Rust.
#
# Windows with MinGW-w64 GCC only, for now (run it from Git Bash or MSYS2).
# On other systems `cargo test` covers the API, but not the header or the link.
#
#   tests/smoke.sh
set -eu
cd "$(dirname "$0")/.."

target=x86_64-pc-windows-gnu
cargo build --release --target "$target" --features table

# The libraries `cargo rustc -- --print native-static-libs` lists, except
# -lwindows.0.52.0: that import library sits inside a crate's folder, where
# a C link can't see it, and MinGW's own system libraries define the same
# symbols.
libs="-lkernel32 -luser32 -lshell32 -lgdi32 -ladvapi32 -lntdll -luserenv -lws2_32 -ldbghelp"

# The header must also compile as C++ (the extern "C" guard).
if command -v g++ >/dev/null 2>&1; then
    g++ -fsyntax-only -Wall -Wextra -Werror -x c++ include/starlark_c.h
fi

out="target/$target/release/smoke.exe"
gcc -std=c99 -pedantic -O2 -Wall -Wextra -Werror -Iinclude tests/smoke.c \
    "target/$target/release/libstarlark_c.a" -static $libs -o "$out"
"$out"
