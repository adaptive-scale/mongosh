//! `internalBinding('buffer')`.

use rquickjs::{
    function::Opt, ArrayBuffer, Coerced, Constructor, Ctx, Exception, IntoJs, Object, Result, String as JsString, Value,
};

use super::functions;
use crate::{
    js::{
        number::{to_i64, to_usize},
        text::{decode_base64, with_code_units},
        Builtin,
    },
    node::{bytes, encoding::Encoding},
};

/// The longest string that Node.js reports. QuickJS strings can be longer.
const MAX_STRING_LENGTH: f64 = 536_870_888.0;
const MAX_LENGTH: f64 = 9_007_199_254_740_991.0;

fn index(value: &Opt<Value<'_>>, default: usize) -> Result<usize> {
    match value.0.as_ref().filter(|value| !value.is_undefined()) {
        None => Ok(default),
        Some(value) => {
            let number = value.get::<Coerced<f64>>()?.0;
            Ok(to_usize(number))
        }
    }
}

fn slice<'js>(
    ctx: Ctx<'js>,
    encoding: Encoding,
    buffer: Value<'js>,
    start: Opt<Value<'js>>,
    end: Opt<Value<'js>>,
) -> Result<Value<'js>> {
    let len = bytes::read(&buffer, <[u8]>::len)?;
    let end = index(&end, len)?.min(len);
    let start = index(&start, 0)?.min(end);
    let decoded = bytes::read(&buffer, |bytes| encoding.decode(bytes.get(start..end).unwrap_or_default()))?;
    decoded.into_js(&ctx)
}

fn write<'js>(
    encoding: Encoding,
    buffer: Value<'js>,
    text: Value<'js>,
    offset: Opt<Value<'js>>,
    length: Opt<Value<'js>>,
) -> Result<usize> {
    let Some(text) = text.as_string() else {
        let error: Object =
            Builtin::TypeError.get::<Constructor>(buffer.ctx())?.construct(("argument must be a string",))?;
        error.set("code", "ERR_INVALID_ARG_TYPE")?;
        return Err(buffer.ctx().throw(error.into_value()));
    };
    let len = bytes::read(&buffer, <[u8]>::len)?;
    let offset = index(&offset, 0)?;
    if offset > len {
        return Err(Exception::throw_range(buffer.ctx(), "\"offset\" is outside of buffer bounds"));
    }
    let limit = index(&length, len - offset)?.min(len - offset);
    let encoded = with_code_units(text, |units| encoding.encode_partial(units, limit))?;
    bytes::write(&buffer, |bytes| {
        let count = encoded.len().min(bytes.len().saturating_sub(offset));
        if count > 0 {
            bytes[offset..offset + count].copy_from_slice(&encoded[..count]);
        }
        count
    })
}

fn compare(left: &[u8], right: &[u8]) -> i32 {
    left.cmp(right) as i32
}

fn compare_offset(
    source: Value<'_>,
    target: Value<'_>,
    target_start: usize,
    source_start: usize,
    target_length: usize,
    source_length: usize,
) -> Result<i32> {
    let ctx = source.ctx().clone();
    let result = bytes::read_pair(&source, &target, |source, target| {
        let source = source.get(source_start..)?;
        let target = target.get(target_start..)?;
        Some(compare(&source[..source_length.min(source.len())], &target[..target_length.min(target.len())]))
    })?;
    result.ok_or_else(|| Exception::throw_range(&ctx, "The value of \"sourceStart\" is out of range."))
}

/// Returns -1 when the pattern is empty and -2 when the range is invalid.
fn fill<'js>(
    buffer: Value<'js>,
    value: Value<'js>,
    start: f64,
    end: f64,
    encoding: Opt<Value<'js>>,
) -> Result<Option<i32>> {
    let len = bytes::read(&buffer, <[u8]>::len)?;
    if start < 0.0 || end > len as f64 {
        return Ok(Some(-2));
    }
    let (start, end) = (to_usize(start), to_usize(end));
    if start >= end {
        return Ok(None);
    }
    let pattern = if let Some(text) = value.as_string() {
        let encoding = Encoding::from_name(encoding.0.as_ref());
        with_code_units(text, |units| encoding.encode(units))?
    } else if bytes::is_bytes(&value) {
        bytes::to_vec(&value)?
    } else {
        vec![low_byte(value.get::<Coerced<f64>>()?.0)]
    };
    if pattern.is_empty() {
        return Ok(Some(-1));
    }
    bytes::write(&buffer, |bytes| {
        for (byte, value) in bytes[start..end].iter_mut().zip(pattern.iter().cycle()) {
            *byte = *value;
        }
    })?;
    Ok(None)
}

/// Find `needle` in `haystack[..end]` from a position that may be negative or
/// past the end, stepping by `step` bytes.
fn search(haystack: &[u8], needle: &[u8], offset: f64, end: Option<f64>, forward: bool, step: usize) -> Option<usize> {
    let len = end.map_or(haystack.len(), |end| to_usize(end).min(haystack.len()));
    let haystack = &haystack[..len];
    let length = len as f64;
    let mut start = if offset < 0.0 { offset + length } else { offset };
    if needle.is_empty() {
        // Nothing is found everywhere, also at the end.
        return Some(to_usize(start).min(len));
    }
    if start < 0.0 {
        if !forward {
            return None;
        }
        start = 0.0;
    }
    if start > length {
        if forward {
            return None;
        }
        start = length;
    }
    let start = to_usize(start);
    if needle.len() > len {
        return None;
    }
    let last = len - needle.len();
    if !forward {
        (0..=start.min(last)).rev().step_by(step).find(|&at| haystack[at..].starts_with(needle))
    } else if step == 1 {
        memchr::memmem::find(&haystack[start..], needle).map(|at| at + start)
    } else {
        (start..=last).step_by(step).find(|&at| haystack[at..].starts_with(needle))
    }
}

/// The position as JavaScript methods return it.
fn position(found: Option<usize>) -> f64 {
    found.map_or(-1.0, |at| at as f64)
}

fn low_byte(number: f64) -> u8 {
    to_i64(number).to_le_bytes()[0]
}

fn index_of_string<'js>(
    buffer: Value<'js>,
    text: JsString<'js>,
    offset: f64,
    encoding: i32,
    forward: bool,
    end: Opt<Option<f64>>,
) -> Result<f64> {
    let encoding = Encoding::from_index(encoding);
    let needle = with_code_units(&text, |units| encoding.encode(units))?;
    let step = if encoding == Encoding::Utf16le { 2 } else { 1 };
    bytes::read(&buffer, |bytes| position(search(bytes, &needle, offset, end.0.flatten(), forward, step)))
}

fn index_of_buffer<'js>(
    buffer: Value<'js>,
    needle: Value<'js>,
    offset: f64,
    encoding: i32,
    forward: bool,
    end: Opt<Option<f64>>,
) -> Result<f64> {
    let step = if Encoding::from_index(encoding) == Encoding::Utf16le { 2 } else { 1 };
    bytes::read_pair(&buffer, &needle, |bytes, needle| {
        position(search(bytes, needle, offset, end.0.flatten(), forward, step))
    })
}

fn index_of_number(buffer: Value<'_>, byte: f64, offset: f64, forward: bool, end: Opt<Option<f64>>) -> Result<f64> {
    let needle = [low_byte(byte)];
    bytes::read(&buffer, |bytes| position(search(bytes, &needle, offset, end.0.flatten(), forward, 1)))
}

fn swap<const N: usize>(buffer: Value<'_>) -> Result<Value<'_>> {
    bytes::write(&buffer, |bytes| bytes.as_chunks_mut::<N>().0.iter_mut().for_each(|chunk| chunk.reverse()))?;
    Ok(buffer)
}

/// Returns -1 for a truncated input and -2 for an invalid character.
fn atob<'js>(ctx: Ctx<'js>, text: JsString<'js>) -> Result<Value<'js>> {
    let decoded = with_code_units(&text, |units| {
        let mut digits: Vec<u8> = Vec::with_capacity(units.len());
        for &unit in units {
            match u8::try_from(unit) {
                Ok(b'\t' | b'\n' | 0x0c | b'\r' | b' ') => {}
                Ok(byte) => digits.push(byte),
                Err(_) => return Err(-2),
            }
        }
        if digits.len().is_multiple_of(4) {
            for _ in 0..2 {
                if digits.last() == Some(&b'=') {
                    digits.pop();
                }
            }
        }
        if digits.iter().any(|byte| !byte.is_ascii_alphanumeric() && !matches!(byte, b'+' | b'/')) {
            return Err(-2);
        }
        if digits.len() % 4 == 1 {
            return Err(-1);
        }
        Ok(decode_base64(&digits.into_iter().map(u16::from).collect::<Vec<_>>()))
    })?;
    match decoded {
        Ok(bytes) => Encoding::Latin1.decode(&bytes).into_js(&ctx),
        Err(code) => code.into_js(&ctx),
    }
}

fn btoa<'js>(ctx: Ctx<'js>, text: JsString<'js>) -> Result<Value<'js>> {
    let bytes =
        with_code_units(&text, |units| units.iter().map(|&unit| u8::try_from(unit).ok()).collect::<Option<Vec<_>>>())?;
    match bytes {
        Some(bytes) => Encoding::Base64.decode(&bytes).into_js(&ctx),
        None => (-1).into_js(&ctx),
    }
}

pub(super) fn buffer<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    binding.set("kMaxLength", MAX_LENGTH)?;
    binding.set("kStringMaxLength", MAX_STRING_LENGTH)?;
    for (name, encoding) in [
        ("asciiSlice", Encoding::Ascii),
        ("base64Slice", Encoding::Base64),
        ("base64urlSlice", Encoding::Base64Url),
        ("latin1Slice", Encoding::Latin1),
        ("hexSlice", Encoding::Hex),
        ("ucs2Slice", Encoding::Utf16le),
        ("utf8Slice", Encoding::Utf8),
    ] {
        functions!(ctx, binding; name => move |ctx, buffer, start, end| slice(ctx, encoding, buffer, start, end););
    }
    for (name, encoding) in [
        ("asciiWriteStatic", Encoding::Latin1),
        ("latin1WriteStatic", Encoding::Latin1),
        ("utf8WriteStatic", Encoding::Utf8),
        ("base64Write", Encoding::Base64),
        ("base64urlWrite", Encoding::Base64Url),
        ("hexWrite", Encoding::Hex),
        ("ucs2Write", Encoding::Utf16le),
    ] {
        functions!(ctx, binding; name => move |buffer, text, offset, length| write(encoding, buffer, text, offset, length););
    }
    functions!(ctx, binding;
        "byteLengthUtf8" => |text: JsString<'js>| with_code_units(&text, crate::node::encoding::utf8_length);
        "compare" => |left: Value<'js>, right: Value<'js>| bytes::read_pair(&left, &right, compare);
        "compareOffset" => compare_offset;
        "copy" => |source: Value<'js>, target: Value<'js>, target_start: usize, source_start: usize, count: usize| {
            bytes::copy(&source, source_start, &target, target_start, count)
        };
        "fill" => fill;
        "isAscii" => |value: Value<'js>| bytes::read(&value, <[u8]>::is_ascii);
        "isUtf8" => |value: Value<'js>| bytes::read(&value, |bytes| std::str::from_utf8(bytes).is_ok());
        "stringLengthUtf8" => |value: Value<'js>| {
            bytes::read(&value, |bytes| String::from_utf8_lossy(bytes).encode_utf16().count())
        };
        "indexOfString" => index_of_string;
        "indexOfBuffer" => index_of_buffer;
        "indexOfNumber" => index_of_number;
        "swap16" => swap::<2>;
        "swap32" => swap::<4>;
        "swap64" => swap::<8>;
        "atob" => atob;
        "btoa" => btoa;
        "createUnsafeArrayBuffer" => |ctx: Ctx<'js>, size: f64| {
            // Zeroed memory costs little and cannot expose old contents.
            let size = to_usize(size);
            let mut data = Vec::new();
            if data.try_reserve_exact(size).is_err() {
                return Err(Exception::throw_range(&ctx, "Array buffer allocation failed"));
            }
            data.resize(size, 0u8);
            ArrayBuffer::new(ctx, data)
        };
        "setDetachKey" => |_buffer: Value<'js>, _key: Value<'js>| {};
    );
    Ok(())
}
