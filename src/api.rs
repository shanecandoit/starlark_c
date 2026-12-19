//! The Table API as Starlark sees it (Cargo feature `table`).
//!
//! Nothing here touches rows. Every call builds a plan node (a JSON object),
//! and `main` returns plans for the host to execute: a Table in main's result
//! comes back as its plan (json.rs). Every call also counts one op, the `ops`
//! metric.
//!
//! Plan nodes:
//!
//! ```text
//! table nodes   {"op": "input", "slot": name}
//!               {"op": "literal", "columns": [{"name", "values": [scalar...]}]}
//!               {"op": "filter", "input", "predicate"}
//!               {"op": "select" | "with_columns", "input", "exprs": [expr...]}
//!               {"op": "rename", "input", "mapping": [[old, new]...]}
//!               {"op": "drop", "input", "columns": [name...]}
//!               {"op": "sort", "input", "by": [expr...], "descending": [bool...]}
//!               {"op": "limit", "input", "n"}
//!               {"op": "unique", "input", "subset": [name...] | null, "keep"}
//!               {"op": "join", "left", "right", "left_on": [expr...], "right_on": [expr...], "how", "suffix"}
//!               {"op": "group_by", "input", "keys": [expr...], "aggs": [expr...]}
//!               {"op": "concat", "inputs": [table...]}
//!               {"op": "map_rows", "input", "fn": id}
//!               {"op": "sql", "query", "tables": {name: table}}
//! expressions   {"col": name}
//!               {"lit": scalar}
//!               {"fn": name, "args": [expr...], ...named parameters}
//!               {"fn": "when", "branches": [[cond, value]...], "otherwise": expr}
//! ```
//!
//! Scalars inside plans are tagged, see scalar.rs.

use std::cell::Cell;
use std::sync::Arc;

use allocative::Allocative;
use anyhow::anyhow;
use anyhow::bail;
use serde_json::Map;
use serde_json::Value as J;
use serde_json::json;
use starlark::collections::SmallMap;
use starlark::environment::GlobalsBuilder;
use starlark::environment::Methods;
use starlark::environment::MethodsBuilder;
use starlark::eval::Evaluator;
use starlark::starlark_module;
use starlark::starlark_simple_value;
use starlark::values::Heap;
use starlark::values::NoSerialize;
use starlark::values::ProvidesStaticType;
use starlark::values::StarlarkPagablePanic;
use starlark::values::StarlarkValue;
use starlark::values::Value;
use starlark::values::list::AllocList;
use starlark::values::list::ListRef;
use starlark::values::none::NoneOr;
use starlark::values::starlark_value;
use starlark::values::tuple::UnpackTuple;

use crate::json::check_depth;
use crate::scalar::to_scalar;

// ---------------------------------------------------------------------------
// The ops counter
// ---------------------------------------------------------------------------

thread_local! {
    static OPS: Cell<u64> = const { Cell::new(0) };
}

pub fn reset_ops() {
    OPS.with(|c| c.set(0));
}

pub fn ops() -> u64 {
    OPS.with(|c| c.get())
}

fn tick() {
    OPS.with(|c| c.set(c.get() + 1));
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// A table: a plan that the host will execute.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("Table({})", plan)]
pub struct TableV {
    #[allocative(skip)]
    pub plan: Arc<J>,
}
starlark_simple_value!(TableV);

impl TableV {
    fn new(plan: J) -> anyhow::Result<Self> {
        check_depth(&plan, 0)?;
        tick();
        Ok(TableV { plan: Arc::new(plan) })
    }

    /// An input slot of `main`. Doesn't count as an op.
    pub fn input(slot: &str) -> Self {
        TableV { plan: Arc::new(json!({ "op": "input", "slot": slot })) }
    }

    fn plan(&self) -> J {
        (*self.plan).clone()
    }
}

/// A column expression.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("Expr({})", node)]
pub struct ExprV {
    #[allocative(skip)]
    node: Arc<J>,
}
starlark_simple_value!(ExprV);

impl ExprV {
    fn new(node: J) -> anyhow::Result<Self> {
        check_depth(&node, 0)?;
        tick();
        Ok(ExprV { node: Arc::new(node) })
    }

    fn node(&self) -> J {
        (*self.node).clone()
    }

    fn call(&self, name: &str, more_args: Vec<J>) -> anyhow::Result<ExprV> {
        let mut args = vec![self.node()];
        args.extend(more_args);
        ExprV::new(json!({ "fn": name, "args": args }))
    }

    fn call_with(&self, name: &str, params: J) -> anyhow::Result<ExprV> {
        let mut node = json!({ "fn": name, "args": [self.node()] });
        if let (J::Object(n), J::Object(p)) = (&mut node, params) {
            n.extend(p);
        }
        ExprV::new(node)
    }
}

/// `when(cond)`, waiting for `.then(value)`.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("when(...)")]
pub struct WhenV {
    #[allocative(skip)]
    branches: Vec<(J, J)>,
    #[allocative(skip)]
    cond: J,
}
starlark_simple_value!(WhenV);

/// `when(cond).then(value)`: either `.when(...)` again, or `.otherwise(value)`.
/// Used as an expression without `.otherwise`, the default is null.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("when(...).then(...)")]
pub struct WhenThenV {
    #[allocative(skip)]
    branches: Vec<(J, J)>,
}
starlark_simple_value!(WhenThenV);

impl WhenThenV {
    fn finish(&self, otherwise: J) -> anyhow::Result<J> {
        let branches: Vec<J> = self.branches.iter().map(|(c, v)| json!([c, v])).collect();
        let node = json!({ "fn": "when", "branches": branches, "otherwise": otherwise });
        check_depth(&node, 0)?;
        Ok(node)
    }
}

/// `table.group_by(...)`, waiting for `.agg(...)`.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("GroupBy")]
pub struct GroupByV {
    #[allocative(skip)]
    input: Arc<J>,
    #[allocative(skip)]
    keys: Vec<J>,
}
starlark_simple_value!(GroupByV);

/// `expr.str`: string functions.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("{}.str", expr)]
pub struct StrNsV {
    expr: ExprV,
}
starlark_simple_value!(StrNsV);

/// `expr.dt`: date functions.
#[derive(Debug, derive_more::Display, ProvidesStaticType, NoSerialize, Allocative, StarlarkPagablePanic)]
#[display("{}.dt", expr)]
pub struct DtNsV {
    expr: ExprV,
}
starlark_simple_value!(DtNsV);

starlark::methods_static!(EXPR_METHODS = expr_methods);
starlark::methods_static!(STR_METHODS = str_methods);
starlark::methods_static!(DT_METHODS = dt_methods);
starlark::methods_static!(WHEN_METHODS = when_methods);
starlark::methods_static!(WHEN_THEN_METHODS = when_then_methods);
starlark::methods_static!(TABLE_METHODS = table_methods);
starlark::methods_static!(GROUP_BY_METHODS = group_by_methods);

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

/// Anything usable as an expression: an Expr, or a scalar (a literal).
fn to_expr(v: Value) -> anyhow::Result<J> {
    if let Some(e) = ExprV::from_value(v) {
        return Ok(e.node());
    }
    if let Some(w) = WhenThenV::from_value(v) {
        return w.finish(json!({ "lit": null }));
    }
    if TableV::from_value(v).is_some() {
        bail!("expected an expression, got a Table");
    }
    if WhenV::from_value(v).is_some() {
        bail!("`when(...)` needs `.then(...)` before it can be used");
    }
    match to_scalar(v) {
        Ok(s) => Ok(json!({ "lit": s })),
        Err(_) => bail!(
            "expected an expression or a scalar, got a value of type `{}`",
            v.get_type()
        ),
    }
}

/// A column reference: a string names a column, anything else is an expression.
fn to_col(v: Value) -> anyhow::Result<J> {
    match v.unpack_str() {
        Some(name) => Ok(json!({ "col": name })),
        None => to_expr(v),
    }
}

fn to_cols(args: &[Value]) -> anyhow::Result<Vec<J>> {
    args.iter().map(|v| to_col(*v)).collect()
}

/// Expressions from `*args` (strings name columns) and `**kwargs` (named).
fn to_named_exprs<'v>(args: &[Value<'v>], kwargs: &SmallMap<String, Value<'v>>) -> anyhow::Result<Vec<J>> {
    let mut out = to_cols(args)?;
    for (name, v) in kwargs.iter() {
        out.push(json!({ "fn": "alias", "args": [to_col(*v)?], "name": name }));
    }
    Ok(out)
}

/// A list of column names: one string, or a list of strings.
fn to_names(v: Value, what: &str) -> anyhow::Result<Vec<J>> {
    if let Some(s) = v.unpack_str() {
        return Ok(vec![json!({ "col": s })]);
    }
    if let Some(list) = ListRef::from_value(v) {
        return to_cols(list.content());
    }
    if let Some(e) = ExprV::from_value(v) {
        return Ok(vec![e.node()]);
    }
    bail!("`{what}` must be a column name, an expression, or a list of them")
}

fn table_arg<'v>(v: Value<'v>, what: &str) -> anyhow::Result<&'v TableV> {
    TableV::from_value(v).ok_or_else(|| anyhow!("{what} must be a Table, got a value of type `{}`", v.get_type()))
}

fn sl_err(e: anyhow::Error) -> starlark::Error {
    starlark::Error::new_other(e)
}

fn binop<'v>(name: &str, lhs: J, rhs: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
    let rhs = to_expr(rhs).map_err(sl_err)?;
    Ok(heap.alloc(ExprV::new(json!({ "fn": name, "args": [lhs, rhs] })).map_err(sl_err)?))
}

const COMPARE_HINT: &str = "expressions can't be compared with operators, because Starlark \
    comparisons always return True or False. Use the methods instead: \
    .eq() .ne() .lt() .le() .gt() .ge()";

// ---------------------------------------------------------------------------
// Expr: operators and methods
// ---------------------------------------------------------------------------

#[starlark_value(type = "Expr")]
impl<'v> StarlarkValue<'v> for ExprV {
    fn get_methods() -> Option<&'static Methods> {
        Some(EXPR_METHODS.methods())
    }

    fn equals(&self, _other: Value<'v>) -> starlark::Result<bool> {
        Err(sl_err(anyhow!("{COMPARE_HINT}")))
    }

    fn compare(&self, _other: Value<'v>) -> starlark::Result<std::cmp::Ordering> {
        Err(sl_err(anyhow!("{COMPARE_HINT}")))
    }

    fn add(&self, rhs: Value<'v>, heap: Heap<'v>) -> Option<starlark::Result<Value<'v>>> {
        Some(binop("add", self.node(), rhs, heap))
    }

    fn radd(&self, lhs: Value<'v>, heap: Heap<'v>) -> Option<starlark::Result<Value<'v>>> {
        Some(to_expr(lhs)
            .and_then(|l| ExprV::new(json!({ "fn": "add", "args": [l, self.node()] })))
            .map(|expr| heap.alloc(expr))
            .map_err(sl_err))
    }

    fn sub(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("sub", self.node(), other, heap)
    }

    fn mul(&self, rhs: Value<'v>, heap: Heap<'v>) -> Option<starlark::Result<Value<'v>>> {
        Some(binop("mul", self.node(), rhs, heap))
    }

    fn rmul(&self, lhs: Value<'v>, heap: Heap<'v>) -> Option<starlark::Result<Value<'v>>> {
        Some(to_expr(lhs)
            .and_then(|l| ExprV::new(json!({ "fn": "mul", "args": [l, self.node()] })))
            .map(|expr| heap.alloc(expr))
            .map_err(sl_err))
    }

    fn div(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("div", self.node(), other, heap)
    }

    fn floor_div(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("floordiv", self.node(), other, heap)
    }

    fn percent(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("mod", self.node(), other, heap)
    }

    fn minus(&self, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        Ok(heap.alloc(self.call("neg", vec![]).map_err(sl_err)?))
    }

    fn bit_and(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("and", self.node(), other, heap)
    }

    fn bit_or(&self, other: Value<'v>, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        binop("or", self.node(), other, heap)
    }

    fn bit_not(&self, heap: Heap<'v>) -> starlark::Result<Value<'v>> {
        Ok(heap.alloc(self.call("not", vec![]).map_err(sl_err)?))
    }
}

#[starlark_module]
fn expr_methods(builder: &mut MethodsBuilder) {
    fn eq<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("eq", vec![to_expr(other)?])
    }

    fn ne<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("ne", vec![to_expr(other)?])
    }

    fn lt<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("lt", vec![to_expr(other)?])
    }

    fn le<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("le", vec![to_expr(other)?])
    }

    fn gt<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("gt", vec![to_expr(other)?])
    }

    fn ge<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] other: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("ge", vec![to_expr(other)?])
    }

    fn not_(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("not", vec![])
    }

    fn is_null(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("is_null", vec![])
    }

    fn is_not_null(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("is_not_null", vec![])
    }

    fn fill_null<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] value: Value<'v>) -> anyhow::Result<ExprV> {
        this.call("fill_null", vec![to_expr(value)?])
    }

    /// True where the value is one of `values` (a list of scalars).
    fn is_in<'v>(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] values: Value<'v>) -> anyhow::Result<ExprV> {
        let list = ListRef::from_value(values).ok_or_else(|| anyhow!("is_in() takes a list of values"))?;
        let values: Vec<J> = list.content().iter().map(|v| to_scalar(*v)).collect::<anyhow::Result<_>>()?;
        this.call_with("is_in", json!({ "values": values }))
    }

    fn alias(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] name: &str) -> anyhow::Result<ExprV> {
        this.call_with("alias", json!({ "name": name }))
    }

    /// Converts to `int`, `float`, `str`, `bool` or `date`.
    fn cast(#[starlark(this)] this: &ExprV, #[starlark(require = pos)] dtype: &str) -> anyhow::Result<ExprV> {
        if !matches!(dtype, "int" | "float" | "str" | "bool" | "date") {
            bail!("cast() takes \"int\", \"float\", \"str\", \"bool\" or \"date\", not {dtype:?}");
        }
        this.call_with("cast", json!({ "dtype": dtype }))
    }

    fn abs(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("abs", vec![])
    }

    fn round(#[starlark(this)] this: &ExprV, #[starlark(default = 0)] decimals: i32) -> anyhow::Result<ExprV> {
        this.call_with("round", json!({ "decimals": decimals }))
    }

    // Aggregations. They are methods, so they don't shadow the built-in
    // min() and max().

    fn sum(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("sum", vec![])
    }

    fn mean(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("mean", vec![])
    }

    fn min(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("min", vec![])
    }

    fn max(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("max", vec![])
    }

    fn n_unique(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("n_unique", vec![])
    }

    fn first(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("first", vec![])
    }

    fn last(#[starlark(this)] this: &ExprV) -> anyhow::Result<ExprV> {
        this.call("last", vec![])
    }

    #[starlark(attribute)]
    fn str(#[starlark(this)] this: &ExprV) -> anyhow::Result<StrNsV> {
        Ok(StrNsV { expr: ExprV { node: this.node.clone() } })
    }

    #[starlark(attribute)]
    fn dt(#[starlark(this)] this: &ExprV) -> anyhow::Result<DtNsV> {
        Ok(DtNsV { expr: ExprV { node: this.node.clone() } })
    }
}

// ---------------------------------------------------------------------------
// Expr namespaces: .str and .dt
// ---------------------------------------------------------------------------

#[starlark_value(type = "ExprStr")]
impl<'v> StarlarkValue<'v> for StrNsV {
    fn get_methods() -> Option<&'static Methods> {
        Some(STR_METHODS.methods())
    }
}

#[starlark_module]
fn str_methods(builder: &mut MethodsBuilder) {
    fn lower(#[starlark(this)] this: &StrNsV) -> anyhow::Result<ExprV> {
        this.expr.call("str.lower", vec![])
    }

    fn upper(#[starlark(this)] this: &StrNsV) -> anyhow::Result<ExprV> {
        this.expr.call("str.upper", vec![])
    }

    fn strip(#[starlark(this)] this: &StrNsV) -> anyhow::Result<ExprV> {
        this.expr.call("str.strip", vec![])
    }

    /// Length in characters (code points).
    fn len(#[starlark(this)] this: &StrNsV) -> anyhow::Result<ExprV> {
        this.expr.call("str.len", vec![])
    }

    /// Plain substring test, not a regular expression.
    fn contains<'v>(#[starlark(this)] this: &StrNsV, #[starlark(require = pos)] text: Value<'v>) -> anyhow::Result<ExprV> {
        this.expr.call("str.contains", vec![to_expr(text)?])
    }

    fn starts_with<'v>(#[starlark(this)] this: &StrNsV, #[starlark(require = pos)] prefix: Value<'v>) -> anyhow::Result<ExprV> {
        this.expr.call("str.starts_with", vec![to_expr(prefix)?])
    }

    fn ends_with<'v>(#[starlark(this)] this: &StrNsV, #[starlark(require = pos)] suffix: Value<'v>) -> anyhow::Result<ExprV> {
        this.expr.call("str.ends_with", vec![to_expr(suffix)?])
    }

    /// Replaces every occurrence of `old` with `new` (plain text).
    fn replace<'v>(
        #[starlark(this)] this: &StrNsV,
        #[starlark(require = pos)] old: Value<'v>,
        #[starlark(require = pos)] new: Value<'v>,
    ) -> anyhow::Result<ExprV> {
        this.expr.call("str.replace", vec![to_expr(old)?, to_expr(new)?])
    }

    /// Characters from `offset` (0-based), `length` of them or to the end.
    fn slice(
        #[starlark(this)] this: &StrNsV,
        #[starlark(require = pos)] offset: i32,
        #[starlark(require = pos, default = NoneOr::None)] length: NoneOr<i32>,
    ) -> anyhow::Result<ExprV> {
        let length = match length {
            NoneOr::None => J::Null,
            NoneOr::Other(n) => json!(n),
        };
        this.expr.call_with("str.slice", json!({ "offset": offset, "length": length }))
    }

    /// Parses dates with a strftime-style format, e.g. "%Y-%m-%d".
    fn to_date(#[starlark(this)] this: &StrNsV, #[starlark(require = pos)] format: &str) -> anyhow::Result<ExprV> {
        this.expr.call_with("str.to_date", json!({ "format": format }))
    }
}

#[starlark_value(type = "ExprDt")]
impl<'v> StarlarkValue<'v> for DtNsV {
    fn get_methods() -> Option<&'static Methods> {
        Some(DT_METHODS.methods())
    }
}

#[starlark_module]
fn dt_methods(builder: &mut MethodsBuilder) {
    fn year(#[starlark(this)] this: &DtNsV) -> anyhow::Result<ExprV> {
        this.expr.call("dt.year", vec![])
    }

    fn month(#[starlark(this)] this: &DtNsV) -> anyhow::Result<ExprV> {
        this.expr.call("dt.month", vec![])
    }

    fn day(#[starlark(this)] this: &DtNsV) -> anyhow::Result<ExprV> {
        this.expr.call("dt.day", vec![])
    }

    /// Monday is 1, Sunday is 7 (ISO 8601).
    fn weekday(#[starlark(this)] this: &DtNsV) -> anyhow::Result<ExprV> {
        this.expr.call("dt.weekday", vec![])
    }

    fn strftime(#[starlark(this)] this: &DtNsV, #[starlark(require = pos)] format: &str) -> anyhow::Result<ExprV> {
        this.expr.call_with("dt.strftime", json!({ "format": format }))
    }
}

// ---------------------------------------------------------------------------
// when / then / otherwise
// ---------------------------------------------------------------------------

#[starlark_value(type = "When")]
impl<'v> StarlarkValue<'v> for WhenV {
    fn get_methods() -> Option<&'static Methods> {
        Some(WHEN_METHODS.methods())
    }
}

#[starlark_module]
fn when_methods(builder: &mut MethodsBuilder) {
    fn then<'v>(#[starlark(this)] this: &WhenV, #[starlark(require = pos)] value: Value<'v>) -> anyhow::Result<WhenThenV> {
        tick();
        let mut branches = this.branches.clone();
        branches.push((this.cond.clone(), to_expr(value)?));
        Ok(WhenThenV { branches })
    }
}

#[starlark_value(type = "WhenThen")]
impl<'v> StarlarkValue<'v> for WhenThenV {
    fn get_methods() -> Option<&'static Methods> {
        Some(WHEN_THEN_METHODS.methods())
    }
}

#[starlark_module]
fn when_then_methods(builder: &mut MethodsBuilder) {
    fn when<'v>(#[starlark(this)] this: &WhenThenV, #[starlark(require = pos)] cond: Value<'v>) -> anyhow::Result<WhenV> {
        tick();
        Ok(WhenV { branches: this.branches.clone(), cond: to_expr(cond)? })
    }

    fn otherwise<'v>(#[starlark(this)] this: &WhenThenV, #[starlark(require = pos)] value: Value<'v>) -> anyhow::Result<ExprV> {
        ExprV::new(this.finish(to_expr(value)?)?)
    }
}

// ---------------------------------------------------------------------------
// Table methods
// ---------------------------------------------------------------------------

#[starlark_value(type = "Table")]
impl<'v> StarlarkValue<'v> for TableV {
    fn get_methods() -> Option<&'static Methods> {
        Some(TABLE_METHODS.methods())
    }
}

#[starlark_module]
fn table_methods(builder: &mut MethodsBuilder) {
    /// Keeps the rows where `predicate` is true.
    fn filter<'v>(#[starlark(this)] this: &TableV, #[starlark(require = pos)] predicate: Value<'v>) -> anyhow::Result<TableV> {
        TableV::new(json!({ "op": "filter", "input": this.plan(), "predicate": to_expr(predicate)? }))
    }

    /// The listed columns or expressions, in order. `name = expr` names one.
    fn select<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(args)] args: UnpackTuple<Value<'v>>,
        #[starlark(kwargs)] kwargs: SmallMap<String, Value<'v>>,
    ) -> anyhow::Result<TableV> {
        let exprs = to_named_exprs(&args.items, &kwargs)?;
        TableV::new(json!({ "op": "select", "input": this.plan(), "exprs": exprs }))
    }

    /// Adds or replaces columns. `name = expr` names one.
    fn with_columns<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(args)] args: UnpackTuple<Value<'v>>,
        #[starlark(kwargs)] kwargs: SmallMap<String, Value<'v>>,
    ) -> anyhow::Result<TableV> {
        let exprs = to_named_exprs(&args.items, &kwargs)?;
        TableV::new(json!({ "op": "with_columns", "input": this.plan(), "exprs": exprs }))
    }

    /// `rename({"old": "new"})` or `rename(old = "new")`.
    fn rename<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(require = pos, default = NoneOr::None)] mapping: NoneOr<SmallMap<String, String>>,
        #[starlark(kwargs)] kwargs: SmallMap<String, String>,
    ) -> anyhow::Result<TableV> {
        let mut pairs = Vec::new();
        if let NoneOr::Other(m) = mapping {
            pairs.extend(m.into_iter().map(|(k, v)| json!([k, v])));
        }
        pairs.extend(kwargs.into_iter().map(|(k, v)| json!([k, v])));
        TableV::new(json!({ "op": "rename", "input": this.plan(), "mapping": pairs }))
    }

    fn drop<'v>(#[starlark(this)] this: &TableV, #[starlark(args)] names: UnpackTuple<&'v str>) -> anyhow::Result<TableV> {
        TableV::new(json!({ "op": "drop", "input": this.plan(), "columns": names.items }))
    }

    /// Stable sort. `descending` is one bool, or one per key.
    fn sort<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(args)] by: UnpackTuple<Value<'v>>,
        #[starlark(require = named, default = NoneOr::None)] descending: NoneOr<Value<'v>>,
    ) -> anyhow::Result<TableV> {
        let by = to_cols(&by.items)?;
        if by.is_empty() {
            bail!("sort() needs at least one column");
        }
        let descending: Vec<bool> = match descending {
            NoneOr::None => vec![false; by.len()],
            NoneOr::Other(v) => match (v.unpack_bool(), ListRef::from_value(v)) {
                (Some(b), _) => vec![b; by.len()],
                (None, Some(list)) => {
                    let flags: Option<Vec<bool>> = list.content().iter().map(|x| x.unpack_bool()).collect();
                    match flags {
                        Some(f) if f.len() == by.len() => f,
                        _ => bail!("`descending` must be a bool or a list of {} bools", by.len()),
                    }
                }
                _ => bail!("`descending` must be a bool or a list of bools"),
            },
        };
        TableV::new(json!({ "op": "sort", "input": this.plan(), "by": by, "descending": descending }))
    }

    fn limit(#[starlark(this)] this: &TableV, #[starlark(require = pos)] n: i32) -> anyhow::Result<TableV> {
        if n < 0 {
            bail!("limit() needs a count of 0 or more, not {n}");
        }
        TableV::new(json!({ "op": "limit", "input": this.plan(), "n": n }))
    }

    /// Removes duplicate rows, keeping order. With column names, rows are
    /// duplicates when those columns match. `keep` is "first", "last" or
    /// "none" (drop every duplicated row).
    fn unique<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(args)] subset: UnpackTuple<&'v str>,
        #[starlark(require = named, default = "first")] keep: &str,
    ) -> anyhow::Result<TableV> {
        if !matches!(keep, "first" | "last" | "none") {
            bail!("`keep` must be \"first\", \"last\" or \"none\", not {keep:?}");
        }
        let subset = if subset.items.is_empty() { J::Null } else { json!(subset.items) };
        TableV::new(json!({ "op": "unique", "input": this.plan(), "subset": subset, "keep": keep }))
    }

    /// `how`: "inner", "left", "right", "full", "semi", "anti" or "cross".
    fn join<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(require = pos)] other: Value<'v>,
        #[starlark(require = named, default = NoneOr::None)] on: NoneOr<Value<'v>>,
        #[starlark(require = named, default = NoneOr::None)] left_on: NoneOr<Value<'v>>,
        #[starlark(require = named, default = NoneOr::None)] right_on: NoneOr<Value<'v>>,
        #[starlark(require = named, default = "inner")] how: &str,
        #[starlark(require = named, default = "_right")] suffix: &str,
    ) -> anyhow::Result<TableV> {
        let other = table_arg(other, "join()'s first argument")?;
        if !matches!(how, "inner" | "left" | "right" | "full" | "semi" | "anti" | "cross") {
            bail!("`how` must be one of inner, left, right, full, semi, anti, cross; not {how:?}");
        }
        let (left_on, right_on) = match (on, left_on, right_on) {
            (NoneOr::Other(on), NoneOr::None, NoneOr::None) => {
                let keys = to_names(on, "on")?;
                (keys.clone(), keys)
            }
            (NoneOr::None, NoneOr::Other(l), NoneOr::Other(r)) => (to_names(l, "left_on")?, to_names(r, "right_on")?),
            (NoneOr::None, NoneOr::None, NoneOr::None) if how == "cross" => (vec![], vec![]),
            _ => bail!("join() needs either `on`, or both `left_on` and `right_on`"),
        };
        if left_on.len() != right_on.len() {
            bail!("`left_on` and `right_on` need the same number of keys");
        }
        TableV::new(json!({
            "op": "join", "left": this.plan(), "right": other.plan(),
            "left_on": left_on, "right_on": right_on, "how": how, "suffix": suffix,
        }))
    }

    /// Groups rows by key columns, in order of first appearance. Follow with `.agg(...)`.
    fn group_by<'v>(#[starlark(this)] this: &TableV, #[starlark(args)] keys: UnpackTuple<Value<'v>>) -> anyhow::Result<GroupByV> {
        tick();
        let keys = to_cols(&keys.items)?;
        if keys.is_empty() {
            bail!("group_by() needs at least one key");
        }
        Ok(GroupByV { input: this.plan.clone(), keys })
    }

    /// Calls `fn(row)` once per row, with the row as a dict. It returns the
    /// new row as a dict, or None to drop the row. Slow: every call counts as
    /// an op.
    fn map_rows<'v>(
        #[starlark(this)] this: &TableV,
        #[starlark(require = pos)] func: Value<'v>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<TableV> {
        if func.get_type() != "function" {
            bail!("map_rows() takes a function, got a value of type `{}`", func.get_type());
        }
        // Remember the function in the module's extra value, which survives
        // freezing, so the engine can call it after `main` returns.
        let module = eval.module();
        let mut fns: Vec<Value<'v>> = match module.extra_value() {
            Some(list) => ListRef::from_value(list).map(|l| l.content().to_vec()).unwrap_or_default(),
            None => Vec::new(),
        };
        let id = fns.len();
        fns.push(func);
        module.set_extra_value(eval.heap().alloc(AllocList(fns)));
        TableV::new(json!({ "op": "map_rows", "input": this.plan(), "fn": id }))
    }
}

#[starlark_value(type = "GroupBy")]
impl<'v> StarlarkValue<'v> for GroupByV {
    fn get_methods() -> Option<&'static Methods> {
        Some(GROUP_BY_METHODS.methods())
    }
}

#[starlark_module]
fn group_by_methods(builder: &mut MethodsBuilder) {
    /// One row per group: the keys, then the aggregations. `name = expr` names one.
    fn agg<'v>(
        #[starlark(this)] this: &GroupByV,
        #[starlark(args)] args: UnpackTuple<Value<'v>>,
        #[starlark(kwargs)] kwargs: SmallMap<String, Value<'v>>,
    ) -> anyhow::Result<TableV> {
        let aggs = to_named_exprs(&args.items, &kwargs)?;
        TableV::new(json!({ "op": "group_by", "input": (*this.input).clone(), "keys": this.keys, "aggs": aggs }))
    }
}

// ---------------------------------------------------------------------------
// Globals
// ---------------------------------------------------------------------------

#[starlark_module]
#[starlark_types(TableV as Table, ExprV as Expr)]
pub(crate) fn table_globals(builder: &mut GlobalsBuilder) {
    /// A column, by name.
    fn col(#[starlark(require = pos)] name: &str) -> anyhow::Result<ExprV> {
        ExprV::new(json!({ "col": name }))
    }

    /// A literal value.
    fn lit<'v>(#[starlark(require = pos)] value: Value<'v>) -> anyhow::Result<ExprV> {
        ExprV::new(json!({ "lit": to_scalar(value)? }))
    }

    /// The number of rows (in a group, inside `agg`).
    fn count() -> anyhow::Result<ExprV> {
        ExprV::new(json!({ "fn": "count", "args": [] }))
    }

    /// `when(cond).then(value)`, then more `.when(...).then(...)`, then `.otherwise(value)`.
    fn when<'v>(#[starlark(require = pos)] cond: Value<'v>) -> anyhow::Result<WhenV> {
        tick();
        Ok(WhenV { branches: Vec::new(), cond: to_expr(cond)? })
    }

    /// A table from columns: `table(name = [values...], ...)`. Every cell
    /// counts in the `literals` metric.
    fn table<'v>(#[starlark(kwargs)] columns: SmallMap<String, Value<'v>>, heap: Heap<'v>) -> anyhow::Result<TableV> {
        let mut out = Vec::new();
        let mut rows: Option<usize> = None;
        for (name, v) in columns.iter() {
            let values: Vec<J> = v
                .iterate(heap)
                .map_err(|_| anyhow!("column `{name}` must be a list of values"))?
                .map(to_scalar)
                .collect::<anyhow::Result<_>>()
                .map_err(|e| anyhow!("column `{name}`: {e}"))?;
            match rows {
                Some(n) if n != values.len() => {
                    bail!("column `{name}` has {} values, but the columns before it have {n}", values.len())
                }
                _ => rows = Some(values.len()),
            }
            out.push(json!({ "name": name, "values": values }));
        }
        TableV::new(json!({ "op": "literal", "columns": out }))
    }

    /// Runs a SQLite query. Each keyword argument is a table the query can use
    /// by that name: `sql("select * from t where x > 1", t = orders)`.
    fn sql<'v>(
        #[starlark(require = pos)] query: &str,
        #[starlark(kwargs)] tables: SmallMap<String, Value<'v>>,
    ) -> anyhow::Result<TableV> {
        let mut named = Map::new();
        for (name, v) in tables.iter() {
            named.insert(name.clone(), table_arg(*v, &format!("sql() table `{name}`"))?.plan());
        }
        TableV::new(json!({ "op": "sql", "query": query, "tables": named }))
    }

    /// The rows of several tables, one after another.
    fn concat<'v>(#[starlark(args)] tables: UnpackTuple<Value<'v>>) -> anyhow::Result<TableV> {
        let inputs: Vec<J> = tables
            .items
            .iter()
            .map(|v| table_arg(*v, "each concat() argument").map(|t| t.plan()))
            .collect::<anyhow::Result<_>>()?;
        if inputs.is_empty() {
            bail!("concat() needs at least one table");
        }
        TableV::new(json!({ "op": "concat", "inputs": inputs }))
    }
}
