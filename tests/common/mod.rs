//! Calls the C API the way a C program would: strings in, JSON out.

#![allow(dead_code)]

use std::ffi::CStr;
use std::ffi::CString;
use std::ffi::c_char;

use serde_json::Value as J;
use starlark_c::*;

/// Parses a string the library returned, and frees it.
unsafe fn take(p: *mut c_char) -> J {
    let j = serde_json::from_str(CStr::from_ptr(p).to_str().unwrap()).unwrap();
    slc_free_string(p);
    j
}

pub fn version() -> String {
    unsafe { CStr::from_ptr(slc_version()) }.to_str().unwrap().to_owned()
}

pub fn check(source: &str) -> J {
    let src = CString::new(source).unwrap();
    unsafe { take(slc_check(src.as_ptr())) }
}

/// One `slc_eval` call.
pub fn eval(source: &str, request: J) -> J {
    eval_raw(source, &request.to_string())
}

pub fn eval_raw(source: &str, request: &str) -> J {
    let src = CString::new(source).unwrap();
    let req = CString::new(request).unwrap();
    unsafe { take(slc_eval(src.as_ptr(), req.as_ptr())) }
}

/// A run from `slc_run`, freed on drop.
pub struct Run(pub *mut SlcRun);

impl Run {
    pub fn new(source: &str, request: J) -> Run {
        let src = CString::new(source).unwrap();
        let req = CString::new(request.to_string()).unwrap();
        Run(unsafe { slc_run(src.as_ptr(), req.as_ptr()) })
    }

    pub fn result(&self) -> J {
        unsafe { serde_json::from_str(CStr::from_ptr(slc_result(self.0)).to_str().unwrap()).unwrap() }
    }

    pub fn call(&self, fn_id: u32, row: J) -> J {
        let row = CString::new(row.to_string()).unwrap();
        unsafe { take(slc_call(self.0, fn_id, row.as_ptr())) }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        unsafe { slc_free(self.0) }
    }
}

/// The result of `slc_run` + `slc_result`.
pub fn run(source: &str, request: J) -> J {
    Run::new(source, request).result()
}
