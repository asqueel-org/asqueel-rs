//! ABI v1. One model per client. Calls on a handle must be serialized.
use asqueel::raw::RawCompiler;
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};

#[cfg(target_arch = "wasm32")]
type Keys = ();
#[cfg(not(target_arch = "wasm32"))]
use asqueel_optimizer::{inspect_bound, Keys};

pub struct Handle(Result<RawCompiler, String>, Option<Keys>);

/// # Safety
/// source must be a NUL-terminated UTF-8 TYTX string.
#[no_mangle]
pub unsafe extern "C" fn asql_v1_open(source: *const c_char) -> *mut Handle {
    let model = catch_unwind(|| {
        let text = CStr::from_ptr(source).to_str().map_err(|e| e.to_string())?;
        RawCompiler::new(text).map_err(|e| e.to_string())
    })
    .unwrap_or_else(|_| Err("Rust model initialization failed".into()));
    Box::into_raw(Box::new(Handle(model, None)))
}

/// # Safety
/// handle must be live and exclusively owned. request must be a C string.
/// The caller must release the returned string with asql_v1_free.
#[no_mangle]
pub unsafe extern "C" fn asql_v1_compile(
    handle: *mut Handle,
    request: *const c_char,
) -> *mut c_char {
    compile(handle, request, false)
}

/// Compile a read and apply PostgreSQL rewrites using the same model.
///
/// # Safety
/// Same ownership and serialization requirements as asql_v1_compile.
#[no_mangle]
pub unsafe extern "C" fn asql_v1_compile_optimized(
    handle: *mut Handle,
    request: *const c_char,
) -> *mut c_char {
    compile(handle, request, true)
}

unsafe fn compile(handle: *mut Handle, request: *const c_char, optimize: bool) -> *mut c_char {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<Value, String> {
        let Handle(model, keys) = &mut *handle;
        let compiler = model.as_mut().map_err(|e| e.clone())?;
        let input = serde_json::from_slice(CStr::from_ptr(request).to_bytes())
            .map_err(|e| e.to_string())?;
        let mut output = match compiler.compile(input) {
            Ok(value) if value.get("error").is_some() => return Ok(value),
            Ok(value) => value,
            Err(asqueel::Error::UnsupportedFeature(message)) => {
                return Ok(json!({"error":message, "kind":"unsupported_feature"}));
            }
            Err(error @ asqueel::Error::ManyRelation(_)) => {
                return Ok(json!({"error":error.to_string(), "kind":"unsupported_feature"}));
            }
            Err(error) => return Err(error.to_string()),
        };
        #[cfg(target_arch = "wasm32")]
        if optimize {
            return Err("WebAssembly uses the raw compiler".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if optimize {
            if output["dialect"] != "postgres" {
                return Err("Optimized reads require PostgreSQL".into());
            }
            if keys.is_none() {
                *keys = Some(Keys::from_model(compiler).map_err(|e| e.to_string())?);
            }
            let sql = output["sql"].as_str().ok_or("Missing SQL")?;
            if let Some(plan) = inspect_bound(
                sql,
                keys.as_ref().unwrap(),
                output["clauses"]["constant_slots"].as_object(),
            ) {
                output["sql"] = plan["after"]["sql"].clone();
                output["optimization"] = plan["rule"].clone();
            } else if sql.contains(';') {
                return Err("Optimizer rejected SQL".into());
            } else {
                // SQL dialect extensions can exceed the optimizer parser's grammar.
                // Keep the original Rust SELECT, including every bound parameter.
                output["optimization"] = json!("unparsed");
            }
        }
        Ok(output)
    }))
    .unwrap_or_else(|_| Err("Rust compilation failed".into()));
    let response = result.unwrap_or_else(|error| json!({"error":error}));
    CString::new(response.to_string())
        .expect("escaped JSON")
        .into_raw()
}

/// # Safety
/// Only accepts an unreleased string from asql_v1_compile.
#[no_mangle]
pub unsafe extern "C" fn asql_v1_free(data: *mut c_char) {
    drop(CString::from_raw(data));
}

/// # Safety
/// Only accepts a live handle from asql_v1_open without outstanding calls.
#[no_mangle]
pub unsafe extern "C" fn asql_v1_close(handle: *mut Handle) {
    drop(Box::from_raw(handle));
}

// JS copies UTF-8 bytes here before invoking the same ABI as native clients.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub extern "C" fn asql_alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()) as *mut u8
}

/// # Safety
/// Caller must pass an unreleased buffer and its exact original length.
#[cfg(target_arch = "wasm32")]
#[no_mangle]
pub unsafe extern "C" fn asql_dealloc(ptr: *mut u8, len: usize) {
    drop(Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)));
}
