//! The general API: a script and JSON inputs in, JSON out. These pass with
//! and without the `table` feature.

mod common;

use std::ffi::CString;

use common::*;
use serde_json::Value as J;
use serde_json::json;
use starlark_c::*;

#[test]
fn version_names_both_crates_and_the_features() {
    let features = if cfg!(feature = "table") { " +table" } else { "" };
    assert_eq!(version(), format!("starlark_c 0.2.0{features}; starlark 0.14.3"));
}

#[test]
fn main_gets_json_and_returns_json() {
    let src = "def main(x):\n    return {\"total\": x[\"a\"] + 1.5, \"tags\": [\"p\", \"q\"]}\n";
    let j = eval(src, json!({ "inputs": { "x": { "a": 2 } } }));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], json!({ "total": 3.5, "tags": ["p", "q"] }));
    assert_eq!(j["log"], "");
    assert!(j["ticks"].is_u64(), "{j}");
}

#[test]
fn values_round_trip_unchanged() {
    // Ints and floats stay apart, and keys keep their order.
    let text = r#"{"z":1,"a":3,"b":3.0,"c":[true,null,"ü",-7,0.25],"d":{"y":{},"x":[]}}"#;
    let j = eval_raw("def main(x):\n    return x\n", &format!(r#"{{"inputs": {{"x": {text}}}}}"#));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"].to_string(), text);
}

#[test]
fn big_ints_come_out_exact() {
    let j = eval("def main():\n    return [1 << 70, -(1 << 63)]\n", json!({}));
    assert_eq!(j["value"].to_string(), "[1180591620717411303424,-9223372036854775808]");
}

#[test]
fn ints_become_floats_only_for_float_parameters() {
    // Lua and JavaScript write 100.0 as 100.
    let src = "def main(x: float, n: int, y):\n    return [x, n, y, type(y)]\n";
    let j = eval(src, json!({ "inputs": { "x": 100, "n": 5, "y": 7 } }));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"].to_string(), r#"[100.0,5,7,"int"]"#);

    // An int parameter still refuses a float.
    let j = eval("def main(n: int):\n    return n\n", json!({ "inputs": { "n": 100.0 } }));
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "runtime");
    assert!(j["error"].as_str().unwrap().contains("int"), "{j}");
}

#[test]
fn big_ints_go_in_exact() {
    let src = "def main(x):\n    return [x, x + 1, type(x)]\n";
    for (n, next) in [
        ("1180591620717411303425", "1180591620717411303426"),
        ("-1180591620717411303425", "-1180591620717411303424"),
        ("18446744073709551615", "18446744073709551616"),
        ("9223372036854775807", "9223372036854775808"),
    ] {
        let j = eval_raw(src, &format!(r#"{{"inputs": {{"x": {n}}}}}"#));
        assert_eq!(j["ok"], true, "{j}");
        assert_eq!(j["value"].to_string(), format!(r#"[{n},{next},"int"]"#));
    }
    // Inside containers too.
    let j = eval_raw("def main(x):\n    return x\n", r#"{"inputs": {"x": {"a": [1180591620717411303424]}}}"#);
    assert_eq!(j["value"].to_string(), r#"{"a":[1180591620717411303424]}"#);
}

#[test]
fn exponents_are_floats_and_huge_floats_are_refused() {
    let j = eval_raw("def main(x):\n    return [x, type(x)]\n", r#"{"inputs": {"x": 1e2}}"#);
    assert_eq!(j["value"].to_string(), r#"[100.0,"float"]"#);

    let j = eval_raw("def main(x):\n    return x\n", r#"{"inputs": {"x": [1, 1e400]}}"#);
    assert_eq!(j["kind"], "request", "{j}");
    let error = j["error"].as_str().unwrap();
    assert!(error.contains("input `x`: 1e+400 at \"/1\" is too big for a float"), "{j}");
}

#[test]
fn ints_become_floats_where_annotations_ask() {
    let src = "def main(a: list[float], b: dict[str, float], c: float | None, d: list[list[float]],\n         \
               e: list[int], f: None | float, g: dict[str, list[float]], h: list):\n    \
               return [a, b, c, d, e, f, g, h]\n";
    let inputs = r#"{"a": [1, 2.5], "b": {"x": 1}, "c": 3, "d": [[1], [2, 3]], "e": [1, 2], "f": null, "g": {"k": [4]}, "h": [5]}"#;
    let j = eval_raw(src, &format!(r#"{{"inputs": {inputs}}}"#));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"].to_string(), r#"[[1.0,2.5],{"x":1.0},3.0,[[1.0],[2.0,3.0]],[1,2],null,{"k":[4.0]},[5]]"#);

    // starlark-rust checks a **kwargs annotation against the whole dict. It
    // covers the inputs main doesn't name, and only those.
    let src = "def main(n, m: int, **kw: dict[str, float]):\n    return [n, m, kw]\n";
    let j = eval(src, json!({ "inputs": { "n": 2, "m": 3, "a": 1, "b": 2.5 } }));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"].to_string(), r#"[2,3,{"a":1.0,"b":2.5}]"#);

    // A big int for a float parameter is a float.
    let j = eval_raw("def main(x: float):\n    return x\n", r#"{"inputs": {"x": 1180591620717411303424}}"#);
    assert_eq!(j["value"].as_f64(), Some(1180591620717411303424.0), "{j}");
}

#[test]
fn nan_and_inf_become_null() {
    let j = eval("def main():\n    return [float(\"nan\"), float(\"inf\"), -float(\"inf\"), 1.5]\n", json!({}));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], json!([null, null, null, 1.5]));
}

#[test]
fn strict_refuses_nan_inf_and_int_keys() {
    for src in ["def main():\n    return {\"x\": [1.5, float(\"nan\")]}\n", "def main():\n    return {\"x\": [1.5, -float(\"inf\")]}\n"] {
        assert_eq!(eval(src, json!({ "strict": false }))["value"], json!({ "x": [1.5, null] }));
        let j = eval(src, json!({ "strict": true }));
        assert_eq!(j["kind"], "result", "{j}");
        assert!(j["error"].as_str().unwrap().contains(r#""/x/1""#), "{j}");
    }

    let src = "def main():\n    return {\"k\": {1: \"one\"}}\n";
    assert_eq!(eval(src, json!({}))["value"], json!({ "k": { "1": "one" } }));
    let j = eval(src, json!({ "strict": true }));
    assert_eq!(j["kind"], "result", "{j}");
    assert!(j["error"].as_str().unwrap().contains(r#""/k""#), "{j}");

    assert_eq!(eval(src, json!({ "strict": 1 }))["kind"], "request");
}

#[test]
fn an_int_key_and_its_string_are_one_key_in_json() {
    let j = eval("def main():\n    return {1: \"a\", \"1\": \"b\"}\n", json!({}));
    assert_eq!(j["kind"], "result", "{j}");
    assert!(j["error"].as_str().unwrap().contains("both"), "{j}");
}

#[test]
fn tuples_structs_and_int_keys() {
    let src = "def main():\n    return {\"t\": (1, \"a\"), \"s\": struct(a = 1, b = [2]), \"k\": {1: \"one\", \"two\": 2}}\n";
    let j = eval(src, json!({}));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], json!({ "t": [1, "a"], "s": { "a": 1, "b": [2] }, "k": { "1": "one", "two": 2 } }));
}

#[test]
fn unconvertible_results_name_the_path() {
    let j = eval("def main():\n    return {\"x\": [1, {(1, 2): 3}]}\n", json!({}));
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "result");
    assert!(j["error"].as_str().unwrap().contains("\"/x/1\""), "{j}");

    let j = eval("def main():\n    return {\"a/b\": [len]}\n", json!({}));
    assert_eq!(j["kind"], "result");
    assert!(j["error"].as_str().unwrap().contains("\"/a~1b/0\""), "{j}");
}

#[test]
fn deep_and_self_containing_results_are_errors() {
    let nest = |n: usize| format!("def main():\n    x = []\n    for i in range({n}):\n        x = [x]\n    return x\n");
    // nest(n) is n + 1 lists deep.
    assert_eq!(eval(&nest(99), json!({}))["ok"], true);
    let j = eval(&nest(100), json!({}));
    assert_eq!(j["kind"], "result", "{j}");
    assert!(j["error"].as_str().unwrap().contains("100"), "{j}");
    assert_eq!(eval(&nest(10000), json!({}))["kind"], "result");

    let j = eval("def main():\n    x = []\n    x.append(x)\n    return x\n", json!({}));
    assert_eq!(j["kind"], "result", "{j}");
}

#[test]
fn inputs_must_match_mains_parameters() {
    let src = "def main(a, b = 2):\n    return a + b\n";
    assert_eq!(eval(src, json!({ "inputs": { "a": 1 } }))["value"], 3);

    let j = eval(src, json!({}));
    assert_eq!(j["kind"], "runtime");
    assert!(j["error"].as_str().unwrap().contains("a"), "{j}");

    let j = eval(src, json!({ "inputs": { "a": 1, "c": 3 } }));
    assert_eq!(j["kind"], "runtime");
    assert!(j["error"].as_str().unwrap().contains("c"), "{j}");

    let j = eval("x = 1\n", json!({}));
    assert_eq!(j["kind"], "runtime");
    assert!(j["error"].as_str().unwrap().contains("main"), "{j}");
}

#[test]
fn check_reports_signature_and_metrics() {
    let j = check("def main(rows: list, rate: float = 1.0) -> dict:\n    return {}\n");
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(
        j["main"],
        json!({
            "params": [
                { "name": "rows", "kind": "normal", "type": "list", "default": false },
                { "name": "rate", "kind": "normal", "type": "float", "default": true },
            ],
            "returns": "dict",
        })
    );
    assert_eq!(j["loads"], json!([]));
    assert!(j["size"].as_u64().unwrap() > 10, "{j}");
    assert_eq!(j.get("literals").is_some(), cfg!(feature = "table"), "{j}");
}

#[test]
fn size_ignores_comments_docstrings_and_layout() {
    let plain = "def main(x):\n    return x\n";
    let noisy = r#""""Module docstring."""

# A comment.
def main(x):
    """Function docstring."""

    return x   # trailing comment
"#;
    assert_eq!(check(plain)["size"], check(noisy)["size"]);
    // A string that is used, not a docstring, still counts.
    let used = "def main(x):\n    y = \"not a docstring\"\n    return x\n";
    assert_eq!(check(used)["size"].as_u64().unwrap(), check(plain)["size"].as_u64().unwrap() + 3);
}

#[test]
fn check_reports_parse_errors_and_libraries() {
    let j = check("def main(:\n");
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "parse");

    let j = check("load(\"lib:util\", \"helper\")\nx = 1\n");
    assert_eq!(j["ok"], true);
    assert_eq!(j["main"], J::Null);
    assert_eq!(j["loads"], json!(["lib:util"]));
}

#[test]
fn eval_and_run_agree_and_are_deterministic() {
    let src = "def main(n):\n    return {\"squares\": [i * i for i in range(n)]}\n";
    let req = json!({ "inputs": { "n": 5 } });
    let a = eval(src, req.clone());
    assert_eq!(a, run(src, req.clone()));
    assert_eq!(a.to_string(), eval(src, req).to_string());
}

#[test]
fn print_goes_to_the_log() {
    let j = eval("def main():\n    print('hello', 1)\n    return None\n", json!({}));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], J::Null);
    assert_eq!(j["log"], "hello 1\n");
}

#[test]
fn log_truncation_preserves_utf8() {
    // Three-byte characters make the 64 KiB boundary fall inside a character.
    let src = "def main():\n    print('€' * 30000)\n    print('after')\n    return 1\n";
    let j = eval(src, json!({}));
    assert_eq!(j["ok"], true, "{j}");
    let log = j["log"].as_str().unwrap();
    assert_eq!(log, format!("{}\n[log truncated]\n", "€".repeat((64 << 10) / 3)));
}

#[test]
fn tick_limit_stops_runaway_loops() {
    let src = "def main():\n    for i in range(100000000):\n        pass\n";
    let j = eval(src, json!({ "limits": { "ticks": 10000 } }));
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "limit", "{j}");
}

#[test]
fn timeout_stops_slow_code() {
    let src = "def main():\n    for i in range(1000000000):\n        pass\n";
    let j = eval(src, json!({ "limits": { "timeout_ms": 50 } }));
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "timeout", "{j}");
}

#[test]
fn libraries_load_from_the_request() {
    let src = "load(\"lib:math\", \"double\")\n\ndef main(x):\n    return double(x)\n";
    let req = json!({ "inputs": { "x": 21 }, "libs": { "lib:math": "def double(x):\n    return x * 2\n" } });
    assert_eq!(eval(src, req)["value"], 42);

    let j = eval(src, json!({ "inputs": { "x": 21 } }));
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "load");
}

#[test]
fn bad_requests_are_errors_not_crashes() {
    let src = "def main():\n    return 1\n";
    for req in [json!("not an object"), json!({ "input": {} }), json!({ "inputs": [] }), json!({ "limits": { "ticks": -1 } }), json!({ "limits": { "tick": 1 } })] {
        let j = eval(src, req.clone());
        assert_eq!(j["kind"], "request", "{req} -> {j}");
    }
    assert!(eval(src, json!({ "input": {} }))["error"].as_str().unwrap().contains("`input`"));
    assert_eq!(eval_raw(src, "{")["kind"], "request");

    let s = CString::new(src).unwrap();
    let r = Run(unsafe { slc_run(s.as_ptr(), std::ptr::null()) });
    assert_eq!(r.result()["kind"], "request");
    let p = unsafe { slc_eval(std::ptr::null(), c"{}".as_ptr()) };
    let j: J = serde_json::from_str(unsafe { std::ffi::CStr::from_ptr(p) }.to_str().unwrap()).unwrap();
    unsafe { slc_free_string(p) };
    assert_eq!(j["kind"], "request");
}

#[cfg(not(feature = "table"))]
#[test]
fn without_the_table_feature_tables_are_refused() {
    let j = eval("def main(t):\n    return t\n", json!({ "tables": ["t"] }));
    assert_eq!(j["kind"], "request", "{j}");
    assert!(j["error"].as_str().unwrap().contains("table"), "{j}");

    let r = Run::new("def main():\n    return 1\n", json!({}));
    assert_eq!(r.call(0, json!({}))["kind"], "request");

    // No Table API names either.
    assert_eq!(eval("def main():\n    return col(\"a\")\n", json!({}))["kind"], "runtime");
}
