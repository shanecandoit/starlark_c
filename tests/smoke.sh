#!/usr/bin/env bash
# Builds the library in release mode and uses it the ways a host program will:
#
#   1. links tests/smoke.c against the static library, plus the system
#      libraries rustc says it needs, and runs it;
#   2. links tests/smoke.c against the shared library, and runs it;
#   3. runs examples/python/starlark_c.py on the shared library, if Python 3
#      is installed.
#
# This is the only test that reads include/starlark_c.h; `cargo test` goes
# through Rust. Pass Cargo flags to choose the build:
#
#   tests/smoke.sh                     the general library
#   tests/smoke.sh --features table    with the Table API
#
# Needs a C compiler: $CC, or else cc, gcc or clang. On Windows it builds the
# x86_64-pc-windows-gnu target and links it with MinGW-w64 GCC, so run it from
# Git Bash or MSYS2.
set -euo pipefail
cd "$(dirname "$0")/.."

host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
    # GCC can't link MSVC-built Rust libraries, so build for MinGW instead.
    *-pc-windows-msvc) target=${host%-msvc}-gnu ;;
    *) target=$host ;;
esac
dir="target/$target/release"

cc=${CC:-}
if [ -z "$cc" ]; then
    for c in cc gcc clang; do
        if command -v "$c" >/dev/null 2>&1; then cc=$c; break; fi
    done
fi
if [ -z "$cc" ]; then
    echo "smoke.sh: no C compiler found; set CC" >&2
    exit 1
fi

# Build, and ask rustc which system libraries the static library needs. rustc
# prints them only when it compiles this crate. Cargo 1.91 replays the note
# when the build is up to date, but older versions may not, so the list is
# saved for the next run.
mkdir -p "$dir"
log="$dir/smoke-build.log"
saved="$dir/native-static-libs.txt"
# ${1+"$@"} is "$@": bash 3.2 (macOS) calls an empty "$@" unbound under set -u.
build() {
    cargo rustc --release --lib --target "$target" ${1+"$@"} -- --print native-static-libs 2>&1 | tee "$log"
}
build ${1+"$@"}
if ! grep -q 'native-static-libs: ' "$log" && [ ! -f "$saved" ]; then
    touch src/lib.rs   # up to date, but nothing saved: compile it again
    build ${1+"$@"}
fi
if grep -q 'native-static-libs: ' "$log"; then
    sed -n 's/^.*native-static-libs: //p' "$log" | tail -n 1 > "$saved"
fi
# -lwindows.0.52.0 is an import library inside a crate's folder, where a C
# link can't see it. MinGW's own system libraries define the same symbols.
libs=$(sed 's/-lwindows\.[0-9.]*//g' "$saved")

exe=""
static=""
shared="-L$dir -lstarlark_c"
case "$target" in
    *-windows-gnu)
        exe=".exe"
        static="-static"   # also link GCC's runtime statically
        shared="$dir/libstarlark_c.dll.a"   # the DLL's import library
        dll="$dir/starlark_c.dll"
        ;;
    *-apple-*)
        shared="$shared -Wl,-rpath,$PWD/$dir"
        dll="$dir/libstarlark_c.dylib"
        ;;
    *)
        shared="$shared -Wl,-rpath,$PWD/$dir"
        dll="$dir/libstarlark_c.so"
        ;;
esac

# The header must also compile as C++ (the extern "C" guard).
cxx=${CXX:-}
if [ -z "$cxx" ]; then
    for c in c++ g++ clang++; do
        if command -v "$c" >/dev/null 2>&1; then cxx=$c; break; fi
    done
fi
if [ -n "$cxx" ]; then
    echo "== the header as C++ ($cxx)"
    "$cxx" -fsyntax-only -Wall -Wextra -Werror -x c++ include/starlark_c.h
fi

cflags="-std=c99 -pedantic -O2 -Wall -Wextra -Werror -Iinclude"

echo "== static library ($cc, $libs)"
# shellcheck disable=SC2086 # $cflags, $static and $libs are lists of flags
"$cc" $cflags tests/smoke.c "$dir/libstarlark_c.a" $static $libs -o "$dir/smoke-static$exe"
"$dir/smoke-static$exe"

echo "== shared library ($dll)"
# shellcheck disable=SC2086
"$cc" $cflags tests/smoke.c $shared -o "$dir/smoke-shared$exe"
# On Windows the exe finds the DLL because they're in the same folder.
"$dir/smoke-shared$exe"

py=""
for p in python3 python; do
    if command -v "$p" >/dev/null 2>&1 && "$p" -c 'import sys; sys.exit(sys.version_info < (3, 8))' 2>/dev/null; then
        py=$p
        break
    fi
done
if [ -n "$py" ]; then
    echo "== Python ctypes ($py)"
    "$py" examples/python/starlark_c.py "$dll"
else
    echo "== Python ctypes: skipped, no Python 3.8+ found"
fi
