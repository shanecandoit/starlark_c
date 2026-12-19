//! JSON and Starlark values, both ways.
//!
//! Inputs (`from_json`): objects become dicts, arrays become lists, and key
//! order is kept. Ints stay exact at any size. A JSON int becomes a float
//! where main's annotation asks for one (a `Hint`), because many JSON writers
//! (Lua, JavaScript) write 100.0 as 100.
//!
//! `main`'s result (`to_json`):
//!
//! ```text
//! None, bool, str       the same
//! int                   a number, exact at any size
//! float                 a number; NaN and inf become null (an error if strict)
//! list, tuple           an array
//! dict                  an object; int keys become strings (an error if
//!                       strict), other keys are an error
//! struct                an object
//! Table (feature)       its plan, and its path is listed in `tables`
//! anything else         an error
//! ```
//!
//! Both walk the value themselves instead of using starlark-rust's
//! conversions: errors can name a path, and one level costs one stack frame
//! instead of a dozen. Paths are JSON Pointers (RFC 6901): "" is the whole
//! value, "/a/0" is the first element of key "a".

use std::str::FromStr;

use anyhow::anyhow;
use anyhow::bail;
use num_bigint::BigInt;
use serde_json::Map;
use serde_json::Number;
use serde_json::Value as J;
use starlark::values::Heap;
use starlark::values::Value;
use starlark::values::dict::AllocDict;
use starlark::values::dict::DictRef;
use starlark::values::list::AllocList;
use starlark::values::list::ListRef;
use starlark::values::structs::StructRef;
use starlark::values::tuple::TupleRef;

/// The most lists, tuples, dicts and structs a result may nest. JSON parsers
/// have limits too (serde_json reads 127 levels, and the result object adds
/// one), and the check also stops values that contain themselves.
pub const MAX_DEPTH: usize = 100;

/// Checks an already-converted JSON value, including the nodes of a Table
/// plan. `depth` is the number of containers around the value.
#[cfg(feature = "table")]
pub(crate) fn check_depth(value: &J, depth: usize) -> anyhow::Result<()> {
    if !value.is_array() && !value.is_object() {
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        bail!("JSON is nested more than {MAX_DEPTH} levels deep");
    }
    match value {
        J::Array(values) => values.iter().try_for_each(|value| check_depth(value, depth + 1)),
        J::Object(values) => values.values().try_for_each(|value| check_depth(value, depth + 1)),
        _ => Ok(()),
    }
}

/// Appends one JSON Pointer step to `path` and returns its old length.
fn push(path: &mut String, key: &str) -> usize {
    let len = path.len();
    path.push('/');
    // JSON Pointer escapes: ~ is ~0, / is ~1.
    path.push_str(&key.replace('~', "~0").replace('/', "~1"));
    len
}

// ---------------------------------------------------------------------------
// Inputs
// ---------------------------------------------------------------------------

/// What main's annotation for an input says about reading it. Only floats
/// matter: everything else reads the same whatever the annotation.
#[derive(Debug, PartialEq)]
pub enum Hint {
    Any,
    /// `float`, or `float | None`
    Float,
    /// `list[T]`
    List(Box<Hint>),
    /// `dict[K, T]`
    Dict(Box<Hint>),
}

/// A JSON input as a Starlark value. `path` is where `j` is inside the
/// input, for errors: start it empty.
pub fn from_json<'v>(j: &J, hint: &Hint, heap: Heap<'v>, path: &mut String) -> anyhow::Result<Value<'v>> {
    Ok(match j {
        J::Null => Value::new_none(),
        J::Bool(b) => Value::new_bool(*b),
        J::String(s) => heap.alloc(s.as_str()),
        J::Number(n) => number(n, *hint == Hint::Float, heap).ok_or_else(|| match path.is_empty() {
            true => anyhow!("{n} is too big for a float"),
            false => anyhow!("{n} at {path:?} is too big for a float"),
        })?,
        J::Array(xs) => {
            let hint = if let Hint::List(h) = hint { h } else { &Hint::Any };
            let mut out = Vec::with_capacity(xs.len());
            for (i, x) in xs.iter().enumerate() {
                let len = push(path, &i.to_string());
                out.push(from_json(x, hint, heap, path)?);
                path.truncate(len);
            }
            heap.alloc(AllocList(out))
        }
        J::Object(m) => {
            let hint = if let Hint::Dict(h) = hint { h } else { &Hint::Any };
            let mut out = Vec::with_capacity(m.len());
            for (k, x) in m {
                let len = push(path, k);
                out.push((k.as_str(), from_json(x, hint, heap, path)?));
                path.truncate(len);
            }
            heap.alloc(AllocDict(out))
        }
    })
}

/// A JSON number as an int (exact at any size) or a float. None if a float
/// is wanted and it's out of range.
fn number<'v>(n: &Number, float: bool, heap: Heap<'v>) -> Option<Value<'v>> {
    // serde_json's arbitrary_precision keeps the number as written.
    let text = n.to_string();
    let int = !text.contains(['.', 'e', 'E']);
    if int && !float {
        return Some(match n.as_i64() {
            Some(i) => heap.alloc(i),
            None => heap.alloc(BigInt::from_str(&text).ok()?),
        });
    }
    n.as_f64().map(|f| heap.alloc(f))
}

// ---------------------------------------------------------------------------
// main's result
// ---------------------------------------------------------------------------

pub struct Converted {
    pub value: J,
    /// JSON Pointers to the Tables in the value. Always empty without the
    /// `table` feature.
    #[cfg_attr(not(feature = "table"), allow(dead_code))]
    pub tables: Vec<String>,
}

/// `main`'s result as JSON. With `strict`, NaN, inf and int dict keys are
/// errors instead of null and strings.
pub fn to_json(v: Value, strict: bool) -> anyhow::Result<Converted> {
    let mut walk = Walk { strict, path: String::new(), tables: Vec::new() };
    let value = walk.value(v, 0)?;
    Ok(Converted { value, tables: walk.tables })
}

struct Walk {
    strict: bool,
    /// The JSON Pointer of the value being converted.
    path: String,
    tables: Vec<String>,
}

impl Walk {
    /// Converts one value and everything in it. `depth` is how many
    /// containers hold it.
    fn value(&mut self, v: Value, depth: usize) -> anyhow::Result<J> {
        let path = &self.path;
        #[cfg(feature = "table")]
        if let Some(t) = crate::api::TableV::from_value(v) {
            check_depth(&t.plan, depth).map_err(|e| anyhow!("main's result has a Table at {path:?}: {e}"))?;
            self.tables.push(path.clone());
            return Ok((*t.plan).clone());
        }
        if v.is_none() {
            return Ok(J::Null);
        }
        if let Some(b) = v.unpack_bool() {
            return Ok(J::Bool(b));
        }
        if let Some(s) = v.unpack_str() {
            return Ok(J::String(s.to_owned()));
        }
        if matches!(v.get_type(), "int" | "float") {
            // starlark-rust writes ints exactly at any size, and NaN and inf
            // as null.
            let j = v.to_json_value().map_err(|e| anyhow!("main's result has a number at {path:?} JSON can't hold: {e}"))?;
            if j.is_null() && self.strict {
                bail!("main's result has `{v}` at {path:?}, and JSON has no NaN or infinity (the request asked for strict)");
            }
            return Ok(j);
        }
        if depth >= MAX_DEPTH {
            bail!("main's result is nested more than {MAX_DEPTH} levels deep, or contains itself (at {path:?})");
        }
        if let Some(list) = ListRef::from_value(v) {
            return self.items(list.content(), depth);
        }
        if let Some(tuple) = TupleRef::from_value(v) {
            return self.items(tuple.content(), depth);
        }
        if let Some(dict) = DictRef::from_value(v) {
            let mut out = Map::new();
            for (k, x) in dict.iter() {
                let path = &self.path;
                let key = match k.unpack_str() {
                    Some(s) => s.to_owned(),
                    None if k.get_type() == "int" && !self.strict => k.to_str(),
                    None if k.get_type() == "int" => {
                        bail!("main's result has an int dict key, {k}, at {path:?}, and the request asked for strict JSON")
                    }
                    None => bail!(
                        "main's result has a dict key of type `{}` at {path:?}: JSON keys must be strings (ints are converted)",
                        k.get_type()
                    ),
                };
                if out.contains_key(&key) {
                    bail!("main's result has a dict at {path:?} with both {key} and \"{key}\" as keys, which are one key in JSON");
                }
                let x = self.child(&key, x, depth)?;
                out.insert(key, x);
            }
            return Ok(J::Object(out));
        }
        if let Some(s) = StructRef::from_value(v) {
            let mut out = Map::new();
            for (k, x) in s.iter() {
                let x = self.child(k.as_str(), x, depth)?;
                out.insert(k.as_str().to_owned(), x);
            }
            return Ok(J::Object(out));
        }
        bail!("main's result has a value of type `{}` at {path:?}, which JSON can't hold", v.get_type())
    }

    fn items(&mut self, xs: &[Value], depth: usize) -> anyhow::Result<J> {
        let mut out = Vec::with_capacity(xs.len());
        for (i, x) in xs.iter().enumerate() {
            out.push(self.child(&i.to_string(), *x, depth)?);
        }
        Ok(J::Array(out))
    }

    fn child(&mut self, key: &str, v: Value, depth: usize) -> anyhow::Result<J> {
        let len = push(&mut self.path, key);
        let j = self.value(v, depth + 1)?;
        self.path.truncate(len);
        Ok(j)
    }
}
