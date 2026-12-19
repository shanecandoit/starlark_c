-- Run with LuaJIT and the path to the shared library.
local ffi = require("ffi")
ffi.cdef[[
char *slc_eval(const char *source, const char *request_json);
void slc_free_string(char *s);
]]

local slc = ffi.load(arg[1] or "starlark_c")
local p = slc.slc_eval("def main(x):\n    return x * 2\n", '{"inputs": {"x": 21}}')
local result = ffi.string(p)
slc.slc_free_string(p)

-- The Table API build has additional result fields, so check just the
-- general API's fields here. Host applications can decode the JSON normally.
assert(result:find('"ok":true', 1, true), result)
assert(result:find('"value":42,', 1, true), result)
print(result)
print("LuaJIT example passed")
