//! `main`'s return value as JSON.
//!
//! ```text
//! None, bool, str       the same
//! int                   a number, exact at any size
//! float                 a number; NaN and inf become null
//! list, tuple           an array
//! dict                  an object; int keys become strings, other keys are an error
//! struct                an object
//! Table (feature)       its plan, and its path is listed in `tables`
//! anything else         an error
//! ```
//!
//! This walks the value itself instead of calling starlark-rust's
//! `to_json_value()` on the whole thing: errors can name a path, and one
//! level costs one stack frame instead of a dozen. Paths are JSON Pointers
//! (RFC 6901): "" is the whole value, "/a/0" is the first element of key "a".

use anyhow::anyhow;
use anyhow::bail;
use serde_json::Map;
use serde_json::Value as J;
use starlark::values::Value;
use starlark::values::dict::DictRef;
use starlark::values::list::ListRef;
use starlark::values::structs::StructRef;
use starlark::values::tuple::TupleRef;

/// The most lists, tuples, dicts and structs a result may nest. JSON parsers
/// have limits too (serde_json reads 127 levels, and the result object adds
/// one), and the check also stops values that contain themselves.
pub const MAX_DEPTH: usize = 100;

pub struct Converted {
    pub value: J,
    /// JSON Pointers to the Tables in the value. Always empty without the
    /// `table` feature.
    #[cfg_attr(not(feature = "table"), allow(dead_code))]
    pub tables: Vec<String>,
}

pub fn to_json(v: Value) -> anyhow::Result<Converted> {
    let mut tables = Vec::new();
    let value = walk(v, 0, &mut String::new(), &mut tables)?;
    Ok(Converted { value, tables })
}

/// Converts one value and everything in it. `path` is its JSON Pointer, and
/// `depth` is how many containers hold it.
fn walk(v: Value, depth: usize, path: &mut String, tables: &mut Vec<String>) -> anyhow::Result<J> {
    #[cfg(feature = "table")]
    if let Some(t) = crate::api::TableV::from_value(v) {
        tables.push(path.clone());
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
        // starlark-rust writes ints exactly at any size, and NaN and inf as null.
        return v.to_json_value().map_err(|e| anyhow!("main's result has a number at {path:?} JSON can't hold: {e}"));
    }
    if depth >= MAX_DEPTH {
        bail!("main's result is nested more than {MAX_DEPTH} levels deep, or contains itself (at {path:?})");
    }
    if let Some(list) = ListRef::from_value(v) {
        return items(list.content(), depth, path, tables);
    }
    if let Some(tuple) = TupleRef::from_value(v) {
        return items(tuple.content(), depth, path, tables);
    }
    if let Some(dict) = DictRef::from_value(v) {
        let mut out = Map::new();
        for (k, x) in dict.iter() {
            let key = match k.unpack_str() {
                Some(s) => s.to_owned(),
                None if k.get_type() == "int" => k.to_str(),
                None => bail!(
                    "main's result has a dict key of type `{}` at {path:?}: JSON keys must be strings (ints are converted)",
                    k.get_type()
                ),
            };
            let x = child(&key, x, depth, path, tables)?;
            out.insert(key, x);
        }
        return Ok(J::Object(out));
    }
    if let Some(s) = StructRef::from_value(v) {
        let mut out = Map::new();
        for (k, x) in s.iter() {
            let x = child(k.as_str(), x, depth, path, tables)?;
            out.insert(k.as_str().to_owned(), x);
        }
        return Ok(J::Object(out));
    }
    bail!("main's result has a value of type `{}` at {path:?}, which JSON can't hold", v.get_type())
}

fn items(xs: &[Value], depth: usize, path: &mut String, tables: &mut Vec<String>) -> anyhow::Result<J> {
    let mut out = Vec::with_capacity(xs.len());
    for (i, x) in xs.iter().enumerate() {
        out.push(child(&i.to_string(), *x, depth, path, tables)?);
    }
    Ok(J::Array(out))
}

fn child(key: &str, v: Value, depth: usize, path: &mut String, tables: &mut Vec<String>) -> anyhow::Result<J> {
    let len = path.len();
    path.push('/');
    // JSON Pointer escapes: ~ is ~0, / is ~1.
    path.push_str(&key.replace('~', "~0").replace('/', "~1"));
    let j = walk(v, depth + 1, path, tables)?;
    path.truncate(len);
    Ok(j)
}
