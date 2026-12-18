"""starlark_c from Python, with ctypes and nothing else.

    from starlark_c import Starlark

    sl = Starlark("target/release/libstarlark_c.so")  # or starlark_c.dll, libstarlark_c.dylib
    result = sl.eval("def main(x):\n    return x * 2\n", {"x": 21})
    result["value"]  # 42

Run this file with the library's path to try it:

    python examples/python/starlark_c.py target/release/libstarlark_c.so
"""

import ctypes
import json
import os
import sys


class Starlark:
    """The library, loaded from its .dll, .so or .dylib."""

    def __init__(self, path):
        lib = ctypes.CDLL(os.path.abspath(path))
        lib.slc_version.argtypes = []
        lib.slc_version.restype = ctypes.c_char_p
        # Strings the library returns must be handed back to slc_free_string,
        # so they come back as raw pointers. A c_char_p result would be copied
        # into a Python string and the pointer lost.
        lib.slc_check.argtypes = [ctypes.c_char_p]
        lib.slc_check.restype = ctypes.c_void_p
        lib.slc_eval.argtypes = [ctypes.c_char_p, ctypes.c_char_p]
        lib.slc_eval.restype = ctypes.c_void_p
        lib.slc_free_string.argtypes = [ctypes.c_void_p]
        lib.slc_free_string.restype = None
        self._lib = lib

    def version(self):
        """For example "starlark_c 0.2.0; starlark 0.14.3"."""
        return self._lib.slc_version().decode("utf-8")

    def check(self, source):
        """Parses a script without running it: main's parameters, the
        libraries it loads, and its size."""
        return self._take(self._lib.slc_check(source.encode("utf-8")))

    def eval(self, source, inputs=None, libs=None, limits=None, strict=False):
        """Runs the script's main(**inputs) and returns the result:
        {"ok": True, "value": ..., "log": ..., "ticks": ...} or
        {"ok": False, "kind": ..., "error": ..., ...}. A failing script is a
        result, not an exception."""
        request = {"inputs": inputs or {}}
        if libs:
            request["libs"] = libs
        if limits:
            request["limits"] = limits
        if strict:
            request["strict"] = True
        # JSON has no NaN or infinity; fail here rather than in the library.
        request = json.dumps(request, allow_nan=False)
        return self._take(self._lib.slc_eval(source.encode("utf-8"), request.encode("utf-8")))

    def _take(self, p):
        try:
            return json.loads(ctypes.string_at(p).decode("utf-8"))
        finally:
            self._lib.slc_free_string(p)


SCRIPT = """
def main(prices: list[float], rate: float):
    total = 0.0
    for p in prices:
        total += p
    print("items:", len(prices))
    return {"total": total * rate, "n": len(prices)}
"""


def main(argv):
    if len(argv) != 2:
        sys.exit("usage: starlark_c.py <path to starlark_c.dll, libstarlark_c.so or libstarlark_c.dylib>")
    sl = Starlark(argv[1])
    print(sl.version())

    # JSON writers often send 3.0 as 3; main's annotations turn them into floats.
    result = sl.eval(SCRIPT, {"prices": [3, 4.5], "rate": 2})
    print(result)
    assert result["ok"], result
    assert result["value"] == {"total": 15.0, "n": 2}, result
    assert result["log"] == "items: 2\n", result

    # Ints are exact at any size, both ways.
    big = 2**70 + 1
    result = sl.eval("def main(x):\n    return [x, x + 1]\n", {"x": big})
    assert result["value"] == [big, big + 1], result

    result = sl.eval("def main(:\n")
    assert not result["ok"] and result["kind"] == "parse", result

    params = sl.check(SCRIPT)["main"]["params"]
    assert [p["type"] for p in params] == ["list[float]", "float"], params

    print("python example passed")


if __name__ == "__main__":
    main(sys.argv)
