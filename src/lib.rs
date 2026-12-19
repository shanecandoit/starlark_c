//! starlark_c: Starlark behind a small C API.
//!
//! A script and a JSON request go in, and a JSON result comes out: `main` is
//! called with the request's inputs, and whatever it returns comes back as
//! JSON. Calls only go from the host into this library, never back. See
//! include/starlark_c.h for the API.
//!
//! With the `table` feature, scripts also get the Table API (api.rs). Inputs
//! named in the request's `tables` arrive as Table handles, and Tables in the
//! result come back as plans for the host to execute.

#[cfg(feature = "table")]
mod api;
mod check;
mod json;
#[cfg(feature = "table")]
mod scalar;

use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::CStr;
use std::ffi::CString;
use std::ffi::c_char;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::OnceLock;
use std::time::Duration;
use std::time::Instant;

use anyhow::anyhow;
use serde_json::Map;
use serde_json::Value as J;
use serde_json::json;
use starlark::PrintHandler;
use starlark::environment::FrozenModule;
use starlark::environment::Globals;
use starlark::environment::GlobalsBuilder;
use starlark::environment::LibraryExtension;
use starlark::environment::Module;
use starlark::eval::Evaluator;
use starlark::eval::ReturnFileLoader;
use starlark::syntax::AstModule;
use starlark::values::OwnedFrozenValue;
use starlark::values::Value;
#[cfg(feature = "table")]
use starlark::values::dict::AllocDict;
#[cfg(feature = "table")]
use starlark::values::dict::DictRef;
#[cfg(feature = "table")]
use starlark::values::list::ListRef;

#[cfg(feature = "table")]
use crate::api::TableV;
#[cfg(feature = "table")]
use crate::scalar::from_scalar;
#[cfg(feature = "table")]
use crate::scalar::to_scalar;

/// The version of starlark-rust, as pinned in Cargo.toml.
const STARLARK_VERSION: &str = "0.14.3";

/// Optional features this build has, for the version string.
const FEATURES: &str = if cfg!(feature = "table") { " +table" } else { "" };

/// Name used for the script in error messages.
const CODE_FILENAME: &str = "code.star";

/// The request's top-level keys.
const REQUEST_KEYS: &[&str] = &["inputs", "tables", "libs", "limits", "strict"];

// ---------------------------------------------------------------------------
// Limits
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct Limits {
    /// Function calls plus loop iterations.
    ticks: u64,
    heap_bytes: usize,
    /// Nested Starlark calls.
    call_depth: usize,
    timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            ticks: 10_000_000,
            heap_bytes: 256 << 20,
            call_depth: 200,
            timeout: Duration::from_secs(10),
        }
    }
}

impl Limits {
    fn from_request(j: Option<&J>) -> anyhow::Result<Limits> {
        let mut limits = Limits::default();
        let Some(j) = j else { return Ok(limits) };
        let obj = j.as_object().ok_or_else(|| anyhow!("`limits` must be an object"))?;
        if let Some(key) = obj.keys().find(|key| !matches!(key.as_str(), "ticks" | "heap_bytes" | "call_depth" | "timeout_ms")) {
            return Err(anyhow!("unknown limit `limits.{key}`"));
        }
        let get = |key: &str| -> anyhow::Result<Option<u64>> {
            match obj.get(key) {
                None => Ok(None),
                Some(v) => match v.as_u64() {
                    Some(n) if n > 0 => Ok(Some(n)),
                    _ => Err(anyhow!("`limits.{key}` must be a positive integer")),
                },
            }
        };
        if let Some(n) = get("ticks")? {
            limits.ticks = n;
        }
        if let Some(n) = get("heap_bytes")? {
            limits.heap_bytes = usize::try_from(n).map_err(|_| anyhow!("`limits.heap_bytes` is too large for this platform"))?;
        }
        if let Some(n) = get("call_depth")? {
            limits.call_depth = usize::try_from(n).map_err(|_| anyhow!("`limits.call_depth` is too large for this platform"))?;
        }
        if let Some(n) = get("timeout_ms")? {
            limits.timeout = Duration::from_millis(n);
        }
        Ok(limits)
    }
}

/// Watches one evaluation: applies the limits, and afterwards says which one
/// stopped it, if any.
struct Watch {
    limits: Limits,
    start: Instant,
    timed_out: Cell<bool>,
}

impl Watch {
    fn new(limits: Limits) -> Watch {
        Watch { limits, start: Instant::now(), timed_out: Cell::new(false) }
    }

    fn apply<'a>(&'a self, eval: &mut Evaluator<'_, 'a, '_>) -> anyhow::Result<()> {
        eval.set_max_tick_count(self.limits.ticks)?;
        eval.set_max_heap_size(self.limits.heap_bytes)?;
        eval.set_max_callstack_size(self.limits.call_depth)?;
        eval.set_check_cancelled(Box::new(move || {
            let late = self.start.elapsed() > self.limits.timeout;
            if late {
                self.timed_out.set(true);
            }
            late
        }));
        Ok(())
    }

    /// The error kind for an evaluation that failed.
    fn kind(&self, eval: &Evaluator) -> &'static str {
        if self.timed_out.get() {
            "timeout"
        } else if eval.get_total_tick_count() > self.limits.ticks {
            "limit"
        } else {
            "runtime"
        }
    }
}

/// Collects `print()` output, up to a cap.
#[derive(Default)]
struct Log(RefCell<String>);

const LOG_CAP: usize = 64 << 10;

impl PrintHandler for Log {
    fn println(&self, text: &str) -> starlark::Result<()> {
        let mut log = self.0.borrow_mut();
        if log.len() < LOG_CAP {
            let remaining = LOG_CAP - log.len();
            if text.len() < remaining {
                log.push_str(text);
                log.push('\n');
                if log.len() == LOG_CAP {
                    log.push_str("\n[log truncated]\n");
                }
            } else {
                let mut end = remaining;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                log.push_str(&text[..end]);
                log.push_str("\n[log truncated]\n");
            }
        }
        Ok(())
    }
}

/// Starlark's standard library, plus the deterministic extensions, plus the
/// Table API with the `table` feature. Built once.
fn globals() -> &'static Globals {
    static GLOBALS: OnceLock<Globals> = OnceLock::new();
    GLOBALS.get_or_init(|| {
        let builder = GlobalsBuilder::extended_by(&[
            LibraryExtension::StructType,
            LibraryExtension::Print,
            LibraryExtension::Json,
            LibraryExtension::Map,
            LibraryExtension::Filter,
            LibraryExtension::Typing,
            LibraryExtension::Partial,
        ]);
        #[cfg(feature = "table")]
        let builder = builder.with(api::table_globals);
        builder.build()
    })
}

// ---------------------------------------------------------------------------
// Running a script
// ---------------------------------------------------------------------------

struct Failure {
    kind: &'static str,
    error: String,
}

fn fail(kind: &'static str, error: impl ToString) -> Failure {
    Failure { kind, error: error.to_string() }
}

/// Parses and evaluates the libraries a module loads, recursively.
fn load_libs(
    ast: &AstModule,
    libs: &Map<String, J>,
    limits: Limits,
    loading: &mut Vec<String>,
    done: &mut HashMap<String, FrozenModule>,
) -> Result<(), Failure> {
    for load in ast.loads() {
        let id = load.module_id.to_owned();
        if done.contains_key(&id) {
            continue;
        }
        if loading.contains(&id) {
            return Err(fail("load", format!("libraries load each other in a cycle: {} -> {id}", loading.join(" -> "))));
        }
        let source = libs
            .get(&id)
            .and_then(J::as_str)
            .ok_or_else(|| fail("load", format!("library {id:?} was not provided in `libs`")))?;
        let lib_ast = AstModule::parse(&id, source.to_owned(), &check::dialect()).map_err(|e| fail("parse", e))?;
        loading.push(id.clone());
        load_libs(&lib_ast, libs, limits, loading, done)?;
        loading.pop();

        let frozen = {
            let modules: HashMap<&str, &FrozenModule> = done.iter().map(|(k, v)| (k.as_str(), v)).collect();
            let loader = ReturnFileLoader { modules: &modules };
            let log = Log::default();
            let watch = Watch::new(limits);
            Module::with_temp_heap(|module| {
                {
                    let mut eval = Evaluator::new(&module);
                    eval.set_loader(&loader);
                    eval.set_print_handler(&log);
                    watch.apply(&mut eval).map_err(|e| fail("request", e))?;
                    eval.eval_module(lib_ast, globals()).map_err(|e| fail(watch.kind(&eval), e))?;
                }
                module.freeze().map_err(|e| fail("runtime", format!("{e:?}")))
            })?
        };
        done.insert(id, frozen);
    }
    Ok(())
}

/// What a run produced, besides its result JSON.
#[cfg_attr(not(feature = "table"), allow(dead_code))]
struct RunOutput {
    result: J,
    /// The map_rows functions, kept callable after the run.
    functions: Option<OwnedFrozenValue>,
    limits: Limits,
}

/// An object-valued request key, or an empty object if it's missing.
fn object<'a>(request: &'a Map<String, J>, key: &str, empty: &'a Map<String, J>) -> Result<&'a Map<String, J>, Failure> {
    match request.get(key) {
        None => Ok(empty),
        Some(J::Object(m)) => Ok(m),
        Some(_) => Err(fail("request", format!("`{key}` must be an object"))),
    }
}

/// The request's `tables`: names of inputs that arrive as Table handles.
#[cfg(feature = "table")]
fn table_names<'a>(j: Option<&'a J>, inputs: &Map<String, J>) -> Result<Vec<&'a str>, Failure> {
    let Some(j) = j else { return Ok(Vec::new()) };
    let bad = || fail("request", "`tables` must be a list of input names");
    let mut names: Vec<&str> = Vec::new();
    for name in j.as_array().ok_or_else(bad)? {
        let name = name.as_str().ok_or_else(bad)?;
        if inputs.contains_key(name) {
            return Err(fail("request", format!("`{name}` is in both `inputs` and `tables`")));
        }
        if names.contains(&name) {
            return Err(fail("request", format!("`{name}` is in `tables` twice")));
        }
        names.push(name);
    }
    Ok(names)
}

fn run(source: &str, request: &str) -> RunOutput {
    let mut limits = Limits::default();
    let log = Log::default();
    let mut ticks = 0;
    #[cfg(feature = "table")]
    let mut ops = 0;
    let outcome = (|| -> Result<(J, Option<OwnedFrozenValue>), Failure> {
        let request: J = serde_json::from_str(request).map_err(|e| fail("request", format!("request JSON: {e}")))?;
        let request = request.as_object().ok_or_else(|| fail("request", "the request must be a JSON object"))?;
        if let Some(key) = request.keys().find(|k| !REQUEST_KEYS.contains(&k.as_str())) {
            let expected = REQUEST_KEYS.join(", ");
            return Err(fail("request", format!("unknown request key `{key}`: expected one of {expected}")));
        }
        let empty = Map::new();
        let inputs = object(request, "inputs", &empty)?;
        let libs = object(request, "libs", &empty)?;
        #[cfg(feature = "table")]
        let tables = table_names(request.get("tables"), inputs)?;
        #[cfg(not(feature = "table"))]
        if request.contains_key("tables") {
            return Err(fail("request", "`tables` needs the Table API, which this build doesn't have (Cargo feature `table`)"));
        }
        limits = Limits::from_request(request.get("limits")).map_err(|e| fail("request", e))?;
        let strict = match request.get("strict") {
            None => false,
            Some(J::Bool(b)) => *b,
            Some(_) => return Err(fail("request", "`strict` must be true or false")),
        };

        let ast = AstModule::parse(CODE_FILENAME, source.to_owned(), &check::dialect()).map_err(|e| fail("parse", e))?;
        let hints = check::input_hints(&ast);
        let mut done = HashMap::new();
        load_libs(&ast, libs, limits, &mut Vec::new(), &mut done)?;
        let modules: HashMap<&str, &FrozenModule> = done.iter().map(|(k, v)| (k.as_str(), v)).collect();
        let loader = ReturnFileLoader { modules: &modules };
        let watch = Watch::new(limits);

        Module::with_temp_heap(|module| {
            let result = {
                let mut eval = Evaluator::new(&module);
                eval.set_loader(&loader);
                eval.set_print_handler(&log);
                watch.apply(&mut eval).map_err(|e| fail("request", e))?;
                #[cfg(feature = "table")]
                api::reset_ops();
                let outcome = (|| -> Result<J, Failure> {
                    eval.eval_module(ast, globals()).map_err(|e| fail(watch.kind(&eval), e))?;
                    let main = module
                        .get("main")
                        .ok_or_else(|| fail("runtime", "the script has no `main` function"))?;
                    let heap = module.heap();
                    let mut args: Vec<(&str, Value)> = Vec::new();
                    for (name, v) in inputs {
                        let v = json::from_json(v, hints.get(name), heap, &mut String::new())
                            .map_err(|e| fail("request", format!("input `{name}`: {e}")))?;
                        args.push((name.as_str(), v));
                    }
                    #[cfg(feature = "table")]
                    for name in &tables {
                        args.push((name, heap.alloc(TableV::input(name))));
                    }
                    let ret = eval.eval_function(main, &[], &args).map_err(|e| fail(watch.kind(&eval), e))?;
                    success(ret, strict).map_err(|e| fail("result", e))
                })();
                ticks = eval.get_total_tick_count();
                #[cfg(feature = "table")]
                {
                    ops = api::ops();
                }
                outcome?
            };
            // Freeze only if map_rows registered functions, to keep them
            // callable after this heap is gone.
            let functions = match module.extra_value() {
                None => None,
                Some(_) => module.freeze().map_err(|e| fail("runtime", format!("{e:?}")))?.owned_extra_value(),
            };
            Ok((result, functions))
        })
    })();

    let mut result = match &outcome {
        Ok((r, _)) => r.clone(),
        Err(f) => json!({ "ok": false, "kind": f.kind, "error": f.error }),
    };
    let obj = result.as_object_mut().unwrap();
    obj.insert("log".to_owned(), json!(log.0.into_inner()));
    obj.insert("ticks".to_owned(), json!(ticks));
    let functions = outcome.ok().and_then(|(_, f)| f);
    #[cfg(feature = "table")]
    {
        obj.insert("ops".to_owned(), json!(ops));
        let n = functions.as_ref().map_or(0, |f| ListRef::from_value(f.value()).map_or(0, |l| l.len()));
        obj.insert("functions".to_owned(), json!(n));
    }
    RunOutput { result, functions, limits }
}

/// The result of a run whose `main` returned `ret`.
fn success(ret: Value, strict: bool) -> anyhow::Result<J> {
    let converted = json::to_json(ret, strict)?;
    #[allow(unused_mut)]
    let mut j = json!({ "ok": true, "value": converted.value });
    #[cfg(feature = "table")]
    {
        j["tables"] = json!(converted.tables);
    }
    Ok(j)
}

/// Calls map_rows function `id` on one row.
#[cfg(feature = "table")]
fn call(run: &RunOutput, id: u32, row: &str) -> J {
    let outcome = (|| -> Result<J, Failure> {
        let functions = run.functions.as_ref().ok_or_else(|| fail("request", "this run registered no map_rows functions"))?;
        let row: J = serde_json::from_str(row).map_err(|e| fail("request", format!("row JSON: {e}")))?;
        let row = row.as_object().ok_or_else(|| fail("request", "the row must be a JSON object"))?;
        let watch = Watch::new(run.limits);
        let log = Log::default();
        Module::with_temp_heap(|module| {
            let heap = module.heap();
            // SAFETY: this adds the run's frozen heap to the module's frozen
            // heap, which keeps it alive for as long as the module, and the
            // value is only used inside this closure.
            let list = unsafe { functions.owned_frozen_value(module.frozen_heap()) }.to_value();
            let func = ListRef::from_value(list)
                .and_then(|l| l.content().get(id as usize).copied())
                .ok_or_else(|| fail("request", format!("no map_rows function {id}")))?;
            let mut cells = Vec::with_capacity(row.len());
            for (name, cell) in row {
                let v = from_scalar(cell, heap).map_err(|e| fail("request", format!("column `{name}`: {e}")))?;
                cells.push((name.as_str(), v));
            }
            let row = heap.alloc(AllocDict(cells));

            let mut eval = Evaluator::new(&module);
            eval.set_print_handler(&log);
            watch.apply(&mut eval).map_err(|e| fail("request", e))?;
            let ret = eval.eval_function(func, &[row], &[]).map_err(|e| fail(watch.kind(&eval), e))?;
            if ret.is_none() {
                return Ok(json!({ "ok": true, "row": null, "log": log.0.borrow().clone() }));
            }
            let dict = DictRef::from_value(ret).ok_or_else(|| {
                fail("result", format!("a map_rows function must return a dict or None, got a value of type `{}`", ret.get_type()))
            })?;
            let mut out = Map::new();
            for (k, v) in dict.iter() {
                let name = k.unpack_str().ok_or_else(|| fail("result", format!("row keys must be strings, got `{k}`")))?;
                out.insert(name.to_owned(), to_scalar(v).map_err(|e| fail("result", format!("column `{name}`: {e}")))?);
            }
            Ok(json!({ "ok": true, "row": out, "log": log.0.borrow().clone() }))
        })
    })();
    match outcome {
        Ok(j) => j,
        Err(f) => json!({ "ok": false, "kind": f.kind, "error": f.error }),
    }
}

#[cfg(not(feature = "table"))]
fn call(_run: &RunOutput, _id: u32, _row: &str) -> J {
    json!({
        "ok": false,
        "kind": "request",
        "error": "slc_call needs the Table API, which this build doesn't have (Cargo feature `table`)",
    })
}

// ---------------------------------------------------------------------------
// The C API
// ---------------------------------------------------------------------------

/// A finished run. Opaque to C.
pub struct SlcRun {
    result: CString,
    output: RunOutput,
}

fn to_c(j: &J) -> CString {
    // serde_json escapes NUL, so this can't fail.
    CString::new(j.to_string()).expect("JSON has no NUL bytes")
}

fn panic_json(payload: Box<dyn std::any::Any + Send>) -> J {
    let msg = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned());
    json!({ "ok": false, "kind": "panic", "error": msg })
}

/// Turns a panic into an error result, so it never unwinds into C.
fn guarded(f: impl FnOnce() -> J) -> J {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(panic_json)
}

fn run_guarded(source: &str, request: &str) -> RunOutput {
    catch_unwind(AssertUnwindSafe(|| run(source, request))).unwrap_or_else(|payload| RunOutput {
        result: panic_json(payload),
        functions: None,
        limits: Limits::default(),
    })
}

/// # Safety
/// `s` must be null or a NUL-terminated string.
unsafe fn arg<'a>(s: *const c_char, what: &str) -> Result<&'a str, J> {
    if s.is_null() {
        return Err(json!({ "ok": false, "kind": "request", "error": format!("{what} is NULL") }));
    }
    CStr::from_ptr(s)
        .to_str()
        .map_err(|_| json!({ "ok": false, "kind": "request", "error": format!("{what} is not valid UTF-8") }))
}

/// "starlark_c 0.2.0; starlark 0.14.3", with " +table" after this crate's
/// version when the build has the Table API. Static; don't free it.
#[no_mangle]
pub extern "C" fn slc_version() -> *const c_char {
    static VERSION: OnceLock<CString> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            CString::new(format!("starlark_c {}{FEATURES}; starlark {STARLARK_VERSION}", env!("CARGO_PKG_VERSION")))
                .unwrap()
        })
        .as_ptr()
}

/// Parses a script without running it. Returns JSON; free it with
/// `slc_free_string`.
///
/// # Safety
/// `source` must be null or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn slc_check(source: *const c_char) -> *mut c_char {
    let j = match arg(source, "source") {
        Ok(src) => guarded(|| check::check(CODE_FILENAME, src)),
        Err(e) => e,
    };
    to_c(&j).into_raw()
}

/// Runs a script's `main` and returns the result JSON. Never returns NULL;
/// free the result with `slc_free_string`.
///
/// # Safety
/// `source` and `request_json` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn slc_eval(source: *const c_char, request_json: *const c_char) -> *mut c_char {
    let j = match (arg(source, "source"), arg(request_json, "request_json")) {
        (Ok(src), Ok(req)) => run_guarded(src, req).result,
        (Err(e), _) | (_, Err(e)) => e,
    };
    to_c(&j).into_raw()
}

/// Runs a script's `main` and keeps the run, so its map_rows functions stay
/// callable. Never returns NULL. Read the result with `slc_result`; free the
/// run with `slc_free`.
///
/// # Safety
/// `source` and `request_json` must be null or NUL-terminated strings.
#[no_mangle]
pub unsafe extern "C" fn slc_run(source: *const c_char, request_json: *const c_char) -> *mut SlcRun {
    let output = match (arg(source, "source"), arg(request_json, "request_json")) {
        (Ok(src), Ok(req)) => run_guarded(src, req),
        (Err(e), _) | (_, Err(e)) => RunOutput { result: e, functions: None, limits: Limits::default() },
    };
    let result = to_c(&output.result);
    Box::into_raw(Box::new(SlcRun { result, output }))
}

/// The run's result JSON. Owned by the run: valid until `slc_free`.
///
/// # Safety
/// `run` must come from `slc_run` and not be freed yet.
#[no_mangle]
pub unsafe extern "C" fn slc_result(run: *const SlcRun) -> *const c_char {
    match run.as_ref() {
        Some(r) => r.result.as_ptr(),
        None => c"{\"ok\":false,\"kind\":\"request\",\"error\":\"run is NULL\"}".as_ptr(),
    }
}

/// Calls map_rows function `fn_id` of a run on one row. Returns JSON; free it
/// with `slc_free_string`. Without the `table` feature, always an error.
///
/// # Safety
/// `run` must come from `slc_run` and not be freed yet; `row_json` must be
/// null or a NUL-terminated string. Don't call this for the same run from two
/// threads at once.
#[no_mangle]
pub unsafe extern "C" fn slc_call(run: *const SlcRun, fn_id: u32, row_json: *const c_char) -> *mut c_char {
    let j = match (run.as_ref(), arg(row_json, "row_json")) {
        (None, _) => json!({ "ok": false, "kind": "request", "error": "run is NULL" }),
        (_, Err(e)) => e,
        (Some(r), Ok(row)) => guarded(|| call(&r.output, fn_id, row)),
    };
    to_c(&j).into_raw()
}

/// Frees a run. NULL is ignored.
///
/// # Safety
/// `run` must come from `slc_run` and not be freed already.
#[no_mangle]
pub unsafe extern "C" fn slc_free(run: *mut SlcRun) {
    if !run.is_null() {
        drop(Box::from_raw(run));
    }
}

/// Frees a string returned by `slc_check`, `slc_eval` or `slc_call`. NULL is
/// ignored.
///
/// # Safety
/// `s` must come from one of those functions and not be freed already.
#[no_mangle]
pub unsafe extern "C" fn slc_free_string(s: *mut c_char) {
    if !s.is_null() {
        drop(CString::from_raw(s));
    }
}
