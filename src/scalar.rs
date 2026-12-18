//! Scalars across the C boundary.
//!
//! JSON can't tell 3 from 3.0, and Lua reads JSON numbers as doubles, which
//! are exact only up to 2^53. So every scalar is tagged:
//!
//! ```text
//! null                      None / SQL NULL
//! {"bool": true}
//! {"int": "9007199254740993"}   a 64-bit integer, as a decimal string
//! {"float": 1.5}            or "nan", "inf", "-inf"
//! {"str": "text"}
//! ```

use anyhow::anyhow;
use anyhow::bail;
use serde_json::Value as J;
use serde_json::json;
use starlark::values::Heap;
use starlark::values::UnpackValue;
use starlark::values::Value;
use starlark::values::float::StarlarkFloat;
use starlark::values::none::NoneType;

/// A Starlark value to a tagged scalar, or an error naming what it was.
pub fn to_scalar(v: Value) -> anyhow::Result<J> {
    if v.is_none() {
        return Ok(J::Null);
    }
    if let Some(b) = v.unpack_bool() {
        return Ok(json!({ "bool": b }));
    }
    if let Some(s) = v.unpack_str() {
        return Ok(json!({ "str": s }));
    }
    if v.get_type() == "int" {
        return match i64::unpack_value(v) {
            Ok(Some(i)) => Ok(json!({ "int": i.to_string() })),
            _ => Err(anyhow!("integer {v} doesn't fit in 64 bits")),
        };
    }
    if let Ok(Some(StarlarkFloat(f))) = StarlarkFloat::unpack_value(v) {
        return Ok(json!({ "float": float_json(f) }));
    }
    bail!(
        "expected None, bool, int, float or str, got a value of type `{}`",
        v.get_type()
    )
}

fn float_json(f: f64) -> J {
    if f.is_nan() {
        json!("nan")
    } else if f.is_infinite() {
        json!(if f > 0.0 { "inf" } else { "-inf" })
    } else {
        json!(f)
    }
}

/// A tagged scalar to a Starlark value.
pub fn from_scalar<'v>(j: &J, heap: Heap<'v>) -> anyhow::Result<Value<'v>> {
    let obj = match j {
        J::Null => return Ok(heap.alloc(NoneType)),
        J::Object(o) if o.len() == 1 => o,
        _ => bail!("not a tagged scalar: {j}"),
    };
    let (tag, val) = obj.iter().next().unwrap();
    Ok(match (tag.as_str(), val) {
        ("bool", J::Bool(b)) => heap.alloc(*b),
        ("int", J::String(s)) => heap.alloc(
            s.parse::<i64>()
                .map_err(|_| anyhow!("bad int {s:?}: expected a decimal 64-bit integer"))?,
        ),
        // Accept a plain number too, for hand-written requests.
        ("int", J::Number(n)) => heap.alloc(
            n.as_i64()
                .ok_or_else(|| anyhow!("bad int {n}: expected a 64-bit integer"))?,
        ),
        ("float", J::Number(n)) => heap.alloc(
            n.as_f64()
                .ok_or_else(|| anyhow!("bad float {n}"))?,
        ),
        ("float", J::String(s)) => heap.alloc(match s.as_str() {
            "nan" => f64::NAN,
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            _ => bail!("bad float {s:?}: expected a number, \"nan\", \"inf\" or \"-inf\""),
        }),
        ("str", J::String(s)) => heap.alloc(s.as_str()),
        _ => bail!("not a tagged scalar: {j}"),
    })
}
