//! Compiles the scripts of the Node.js layer to QuickJS bytecode. The shell
//! loads that much faster than it can parse the source.
//!
//! The host's copy of the engine writes the bytecode and the target's copy
//! reads it. Both come from the same crate version, and the format does not
//! depend on the platform.

use std::{
    env,
    error::Error,
    ffi::CString,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    slice,
};

use rquickjs::{qjs, CatchResultExt, Context, Ctx, Runtime};

const LIBRARY: &str = "vendor/node/lib";
const SCRIPTS: &str = "src/node/js";

/// Find the scripts below a directory, as sorted ids and paths.
fn scripts(root: &str) -> Result<Vec<(String, PathBuf)>, Box<dyn Error>> {
    let mut found = Vec::new();
    let mut directories = vec![PathBuf::from(root)];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory)? {
            let path = entry?.path();
            if path.is_dir() {
                directories.push(path);
            } else if path.extension().is_some_and(|extension| extension == "js") {
                let id = path.strip_prefix(root)?.with_extension("");
                found.push((id.to_str().ok_or("a script name is not UTF-8")?.replace('\\', "/"), path));
            }
        }
    }
    found.sort();
    Ok(found)
}

fn compile(ctx: &Ctx<'_>, code: &str, filename: &str, line: i32, strip: u32) -> rquickjs::Result<Vec<u8>> {
    let (code, filename) = (CString::new(code)?, CString::new(filename)?);
    let mut options = qjs::JSEvalOptions {
        version: qjs::JS_EVAL_OPTIONS_VERSION.cast_signed(),
        eval_flags: (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_COMPILE_ONLY).cast_signed(),
        filename: filename.as_ptr(),
        line_num: line,
    };
    let flags = qjs::JS_WRITE_OBJ_BYTECODE | strip;
    // SAFETY: both strings end with a zero and outlive the calls. The output belongs
    // to the engine, which frees it after the copy.
    unsafe {
        let ctx = ctx.as_raw().as_ptr();
        let length = code.as_bytes().len();
        let function = qjs::JS_Eval2(ctx, code.as_ptr(), length as _, &mut options);
        if qjs::JS_IsException(function) {
            return Err(rquickjs::Error::Exception);
        }
        let mut size = 0;
        let bytes = qjs::JS_WriteObject(ctx, &mut size, function, flags.cast_signed());
        qjs::JS_FreeValue(ctx, function);
        if bytes.is_null() {
            return Err(rquickjs::Error::Exception);
        }
        let output = slice::from_raw_parts(bytes, usize::try_from(size).expect("a size in memory")).to_vec();
        qjs::js_free(ctx, bytes.cast());
        Ok(output)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed={LIBRARY}");
    println!("cargo::rerun-if-changed={SCRIPTS}");
    let runtime = Runtime::new()?;
    let context = Context::full(&runtime)?;
    let mut bytecode = Vec::new();
    let mut table = String::new();
    context.with(|ctx| -> Result<(), Box<dyn Error>> {
        for (constant, root) in [("LIBRARY", LIBRARY), ("SCRIPTS", SCRIPTS)] {
            writeln!(table, "const {constant}: &[(&str, Range<usize>)] = &[")?;
            for (id, path) in scripts(root)? {
                let source = fs::read_to_string(&path)?;
                let compiled = if root == LIBRARY {
                    let parameters = if id.starts_with("internal/per_context/") {
                        "exports, primordials, privateSymbols, perIsolateSymbols"
                    } else {
                        "exports, require, module, process, internalBinding, primordials"
                    };
                    // The function starts on line 0, so lines in errors match the file.
                    // The source stays, because `inspect` recognizes classes by their text.
                    compile(&ctx, &format!("(function ({parameters}) {{\n{source}\n}})"), &format!("node:{id}"), 0, 0)
                } else {
                    compile(&ctx, &source, &format!("mongo-sh:{id}"), 1, qjs::JS_WRITE_OBJ_STRIP_SOURCE)
                };
                let compiled = compiled.catch(&ctx).map_err(|error| format!("{}: {error}", path.display()))?;
                let start = bytecode.len();
                bytecode.extend(compiled);
                writeln!(table, "    ({id:?}, {start}..{}),", bytecode.len())?;
            }
            writeln!(table, "];")?;
        }
        Ok(())
    })?;
    let output = env::var_os("OUT_DIR").ok_or("OUT_DIR is not set")?;
    fs::write(Path::new(&output).join("node_scripts.bin"), bytecode)?;
    fs::write(Path::new(&output).join("node_scripts.rs"), table)?;
    Ok(())
}
