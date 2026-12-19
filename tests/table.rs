//! The Table API (Cargo feature `table`), driven the way a host's engine drives it:
//! inputs named in `tables` arrive as handles, and Tables come back as plans.

#![cfg(feature = "table")]

mod common;

use common::*;
use serde_json::Value as J;
use serde_json::json;

fn orders_request() -> J {
    json!({ "tables": ["orders"], "inputs": { "min_amount": 100.0 } })
}

const SPEC_EXAMPLE: &str = r#"
"""Orders over a threshold, and per-customer totals."""

def main(orders: Table, min_amount: float) -> dict:
    big = orders.filter(col("amount").ge(min_amount)).select("order_id", "customer", "amount")
    by_cust = big.group_by("customer").agg(total = col("amount").sum(), n = count())
    return {"big_orders": big, "by_customer": by_cust}
"#;

fn t_request() -> J {
    json!({ "tables": ["t"] })
}

#[test]
fn run_builds_plans_for_the_spec_example() {
    let j = run(SPEC_EXAMPLE, orders_request());
    assert_eq!(j["ok"], true, "{j}");
    let input = json!({ "op": "input", "slot": "orders" });
    let big = json!({
        "op": "select",
        "input": {
            "op": "filter",
            "input": input,
            "predicate": { "fn": "ge", "args": [{ "col": "amount" }, { "lit": { "float": 100.0 } }] },
        },
        "exprs": [{ "col": "order_id" }, { "col": "customer" }, { "col": "amount" }],
    });
    assert_eq!(j["value"]["big_orders"], big);
    assert_eq!(
        j["value"]["by_customer"],
        json!({
            "op": "group_by",
            "input": big,
            "keys": [{ "col": "customer" }],
            "aggs": [
                { "fn": "alias", "args": [{ "fn": "sum", "args": [{ "col": "amount" }] }], "name": "total" },
                { "fn": "alias", "args": [{ "fn": "count", "args": [] }], "name": "n" },
            ],
        })
    );
    // Output slots keep the order main wrote them in, and both are real Tables.
    let keys: Vec<&String> = j["value"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["big_orders", "by_customer"]);
    assert_eq!(j["tables"], json!(["/big_orders", "/by_customer"]));
    // col, ge, filter, select, group_by, col, sum, count, agg
    assert_eq!(j["ops"], 9);
    assert_eq!(j["functions"], 0);
}

#[test]
fn a_whole_number_from_lua_still_reaches_a_float_parameter() {
    // LuaJIT writes 100.0 as 100.
    let req = json!({ "tables": ["orders"], "inputs": { "min_amount": 100 } });
    assert_eq!(run(SPEC_EXAMPLE, req), run(SPEC_EXAMPLE, orders_request()));
}

#[test]
fn run_is_deterministic() {
    let a = run(SPEC_EXAMPLE, orders_request());
    let b = run(SPEC_EXAMPLE, orders_request());
    assert_eq!(a.to_string(), b.to_string());
}

#[test]
fn bare_table_result() {
    let j = run("def main(t: Table) -> Table:\n    return t.limit(3)\n", t_request());
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], json!({ "op": "limit", "input": { "op": "input", "slot": "t" }, "n": 3 }));
    assert_eq!(j["tables"], json!([""]));
}

#[test]
fn deep_table_plans_and_expressions_are_errors() {
    let plan = "def main(t, n):\n    for i in range(n):\n        t = t.limit(1)\n    return t\n";
    assert_eq!(eval(plan, json!({ "tables": ["t"], "inputs": { "n": 99 } }))["ok"], true);
    let j = eval(plan, json!({ "tables": ["t"], "inputs": { "n": 1000 } }));
    assert_eq!(j["kind"], "runtime", "{j}");
    assert!(j["error"].as_str().unwrap().contains("100 levels deep"), "{j}");

    for expression in ["e + 1", "1 + e", "e.abs()", "when(e).then(1)"] {
        let source = format!("def main(t):\n    e = col('x')\n    for i in range(1000):\n        e = {expression}\n    return t.select(e)\n");
        let j = eval(&source, t_request());
        assert_eq!(j["kind"], "runtime", "{j}");
        assert!(j["error"].as_str().unwrap().contains("100 levels deep"), "{j}");
    }
}

#[test]
fn table_plans_count_towards_result_depth() {
    let source = "def main(t, n):\n    for i in range(n):\n        t = [t]\n    return t\n";
    assert_eq!(eval(source, json!({ "tables": ["t"], "inputs": { "n": 99 } }))["ok"], true);
    let j = eval(source, json!({ "tables": ["t"], "inputs": { "n": 100 } }));
    assert_eq!(j["kind"], "result", "{j}");
    assert!(j["error"].as_str().unwrap().contains("100 levels deep"), "{j}");
}

#[test]
fn tables_lists_only_real_tables() {
    let src = r#"
def main(t: Table):
    fake = {"op": "input", "slot": "t"}
    return {"real": t, "fake": fake, "n": 3, "nested": [t, {"x/y~": t}]}
"#;
    let j = run(src, t_request());
    assert_eq!(j["ok"], true, "{j}");
    // A hand-written dict looks like a plan but isn't listed.
    assert_eq!(j["value"]["fake"], j["value"]["real"]);
    assert_eq!(j["value"]["n"], 3);
    assert_eq!(j["tables"], json!(["/real", "/nested/0", "/nested/1/x~1y~0"]));
}

#[test]
fn table_names_must_be_unique() {
    let src = "def main(t: Table):\n    return t\n";
    let j = run(src, json!({ "tables": ["t"], "inputs": { "t": 1 } }));
    assert_eq!(j["kind"], "request", "{j}");
    let j = run(src, json!({ "tables": ["t", "t"] }));
    assert_eq!(j["kind"], "request", "{j}");
    let j = run(src, json!({ "tables": "t" }));
    assert_eq!(j["kind"], "request", "{j}");
}

#[test]
fn check_counts_table_literal_cells() {
    let j = check("def main():\n    return table(a = [1, 2, 3], b = ['x', 'y', 'z'])\n");
    assert_eq!(j["literals"], 6);
}

#[test]
fn operators_build_expressions() {
    let src = r#"
def main(t: Table):
    return t.with_columns(
        total = col("price") * col("qty") + 1,
        flag = col("a").gt(1) & ~col("b").is_null(),
        label = when(col("x").lt(0)).then("neg").when(col("x").eq(0)).then("zero").otherwise("pos"),
        name = col("name").str.strip().str.lower(),
        year = col("d").dt.year(),
    )
"#;
    let j = run(src, t_request());
    assert_eq!(j["ok"], true, "{j}");
    let exprs = &j["value"]["exprs"];
    assert_eq!(
        exprs[0]["args"][0],
        json!({ "fn": "add", "args": [
            { "fn": "mul", "args": [{ "col": "price" }, { "col": "qty" }] },
            { "lit": { "int": "1" } },
        ] })
    );
    assert_eq!(
        exprs[1]["args"][0],
        json!({ "fn": "and", "args": [
            { "fn": "gt", "args": [{ "col": "a" }, { "lit": { "int": "1" } }] },
            { "fn": "not", "args": [{ "fn": "is_null", "args": [{ "col": "b" }] }] },
        ] })
    );
    assert_eq!(exprs[2]["args"][0]["fn"], "when");
    assert_eq!(exprs[2]["args"][0]["branches"].as_array().unwrap().len(), 2);
    assert_eq!(exprs[2]["args"][0]["otherwise"], json!({ "lit": { "str": "pos" } }));
    assert_eq!(exprs[3]["args"][0]["fn"], "str.lower");
    assert_eq!(exprs[4]["args"][0]["fn"], "dt.year");
}

#[test]
fn comparison_operators_explain_the_methods() {
    let j = run("def main(t: Table):\n    return t.filter(col(\"a\") >= 1)\n", t_request());
    assert_eq!(j["ok"], false);
    assert_eq!(j["kind"], "runtime");
    assert!(j["error"].as_str().unwrap().contains(".ge()"), "{j}");
}

#[test]
fn table_literal_sql_join_and_concat() {
    let src = r#"
def main(orders: Table):
    rates = table(currency = ["EUR", "USD"], rate = [1.1, 1.0])
    joined = orders.join(rates, on = "currency", how = "left")
    both = concat(joined, joined)
    return sql("select currency, count(*) as n from t group by currency", t = both)
"#;
    let j = run(src, json!({ "tables": ["orders"] }));
    assert_eq!(j["ok"], true, "{j}");
    let out = &j["value"];
    assert_eq!(out["op"], "sql");
    let join = &out["tables"]["t"]["inputs"][0];
    assert_eq!(join["how"], "left");
    assert_eq!(join["left_on"], json!([{ "col": "currency" }]));
    assert_eq!(
        join["right"]["columns"][1],
        json!({ "name": "rate", "values": [{ "float": 1.1 }, { "float": 1.0 }] })
    );
}

#[test]
fn scalars_inside_plans_stay_tagged() {
    // 2^53 + 1 is not a double; inside a plan it travels as a decimal string.
    let src = "def main(t: Table, big: int):\n    return t.filter(col(\"id\").eq(big)).with_columns(y = lit(float(\"nan\")))\n";
    let j = run(src, json!({ "tables": ["t"], "inputs": { "big": 9007199254740993u64 } }));
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"]["input"]["predicate"]["args"][1], json!({ "lit": { "int": "9007199254740993" } }));
    assert_eq!(j["value"]["exprs"][0]["args"][0], json!({ "lit": { "float": "nan" } }));
}

#[test]
fn signature_mismatches_fail_clearly() {
    // Missing input.
    let j = run(SPEC_EXAMPLE, json!({ "tables": ["orders"] }));
    assert_eq!(j["ok"], false);
    assert!(j["error"].as_str().unwrap().contains("min_amount"), "{j}");

    // Wrong type for an annotated parameter.
    let j = run(SPEC_EXAMPLE, json!({ "tables": ["orders"], "inputs": { "min_amount": "100" } }));
    assert_eq!(j["ok"], false);
    assert!(j["error"].as_str().unwrap().contains("float"), "{j}");

    // An expression isn't a JSON value.
    let j = run("def main():\n    return {\"e\": col(\"a\")}\n", json!({}));
    assert_eq!(j["kind"], "result", "{j}");
    assert!(j["error"].as_str().unwrap().contains("Expr"), "{j}");
}

#[test]
fn map_rows_functions_stay_callable() {
    let src = r#"
def main(orders: Table):
    def tax(row):
        if row["amount"] < 0:
            return None
        return {"order_id": row["order_id"], "tax": row["amount"] * 0.2}
    return orders.map_rows(tax)
"#;
    let r = Run::new(src, json!({ "tables": ["orders"] }));
    let j = r.result();
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"], json!({ "op": "map_rows", "input": { "op": "input", "slot": "orders" }, "fn": 0 }));
    assert_eq!(j["functions"], 1);

    let row = r.call(0, json!({ "order_id": { "int": "7" }, "amount": { "float": 50.0 } }));
    assert_eq!(row["ok"], true, "{row}");
    assert_eq!(row["row"], json!({ "order_id": { "int": "7" }, "tax": { "float": 10.0 } }));

    let dropped = r.call(0, json!({ "order_id": { "int": "8" }, "amount": { "float": -1.0 } }));
    assert_eq!(dropped["row"], J::Null);

    let bad = r.call(0, json!({ "order_id": { "int": "9" } }));
    assert_eq!(bad["ok"], false);
    assert_eq!(bad["kind"], "runtime");

    let missing = r.call(5, json!({}));
    assert_eq!(missing["ok"], false);
}

#[test]
fn libraries_can_use_the_table_api() {
    let src = "load(\"lib:money\", \"over\")\n\ndef main(orders: Table):\n    return orders.filter(over(\"amount\", 100))\n";
    let req = json!({
        "tables": ["orders"],
        "libs": { "lib:money": "def over(name, limit):\n    return col(name).gt(limit)\n" },
    });
    let j = run(src, req);
    assert_eq!(j["ok"], true, "{j}");
    assert_eq!(j["value"]["predicate"]["fn"], "gt");
}
