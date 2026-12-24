//! JavaScript strings as UTF-16 code units, and the bytes they encode.

use rquickjs::{Ctx, Error, Function, Result, String as JsString, Value};

use super::Builtin;

pub(crate) fn to_js_string<'js>(ctx: &Ctx<'js>, value: Option<Value<'js>>) -> Result<JsString<'js>> {
    let string: Function = Builtin::String.get(ctx)?;
    string.call((value.unwrap_or_else(|| Value::new_undefined(ctx.clone())),))
}

pub(crate) fn with_code_units<T>(value: &JsString<'_>, read: impl FnOnce(&[u16]) -> T) -> Result<T> {
    use rquickjs::qjs;
    use std::{ptr::NonNull, slice};

    struct Buffer<'a, 'js> {
        ctx: &'a Ctx<'js>,
        data: NonNull<u16>,
    }

    impl Drop for Buffer<'_, '_> {
        fn drop(&mut self) {
            // SAFETY: this buffer holds the reference acquired by QuickJS below.
            unsafe { qjs::JS_FreeCStringUTF16(self.ctx.as_raw().as_ptr(), self.data.as_ptr()) };
        }
    }

    let ctx = value.ctx();
    let mut len = 0;
    // SAFETY: the string and its context are alive. QuickJS returns immutable UTF-16
    // storage and retains it until JS_FreeCStringUTF16, including lone surrogates.
    let data = unsafe { qjs::JS_ToCStringLenUTF16(ctx.as_raw().as_ptr(), &mut len, value.as_raw()) };
    let data = NonNull::new(data.cast_mut()).ok_or(Error::Exception)?;
    let buffer = Buffer { ctx, data };
    let len = usize::try_from(len).expect("the string is in memory");
    // SAFETY: the buffer holds this many units until it is dropped.
    let units = unsafe { slice::from_raw_parts(buffer.data.as_ptr(), len) };
    Ok(read(units))
}

/// Decode UTF-8, replacing what is invalid.
pub(crate) fn from_utf8_lossy(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Read a string for display, replacing each lone surrogate.
pub(crate) fn display_text(value: &JsString<'_>) -> Result<String> {
    value.to_string().or_else(|_| with_code_units(value, String::from_utf16_lossy))
}

pub(crate) fn code_units(value: JsString<'_>) -> Result<Vec<u16>> {
    with_code_units(&value, <[u16]>::to_vec)
}

/// Create a string that may hold lone surrogates, which Rust strings cannot.
pub(crate) fn from_code_units<'js>(ctx: &Ctx<'js>, units: &[u16]) -> Result<Value<'js>> {
    use rquickjs::qjs;

    // SAFETY: QuickJS copies the units before it returns a new string or an exception.
    let value = unsafe {
        let raw = qjs::JS_NewStringUTF16(ctx.as_raw().as_ptr(), units.as_ptr(), units.len() as _);
        if qjs::JS_IsException(raw) {
            return Err(Error::Exception);
        }
        Value::from_raw(ctx.clone(), raw)
    };
    Ok(value)
}

/// Accept both alphabets, skip other characters and stop at padding, as Node does.
pub(crate) fn decode_base64(units: &[u16]) -> Vec<u8> {
    let mut output = Vec::with_capacity(units.len() / 4 * 3);
    let mut accumulator = 0u16;
    let mut bits = 0;
    for &unit in units {
        let sextet = match u8::try_from(unit) {
            Ok(c @ b'A'..=b'Z') => c - b'A',
            Ok(c @ b'a'..=b'z') => c - b'a' + 26,
            Ok(c @ b'0'..=b'9') => c - b'0' + 52,
            Ok(b'+' | b'-') => 62,
            Ok(b'/' | b'_') => 63,
            Ok(b'=') => break,
            _ => continue,
        };
        accumulator = (accumulator << 6) | u16::from(sextet);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((accumulator >> bits).to_le_bytes()[0]);
        }
    }
    output
}

pub(crate) fn from_base64(text: &JsString<'_>) -> Result<Vec<u8>> {
    with_code_units(text, decode_base64)
}

/// The value of a hexadecimal digit, given as a byte or a UTF-16 code unit.
pub(crate) fn hex_digit(unit: impl Into<u16>) -> Option<u8> {
    match u8::try_from(unit.into()).ok()? {
        digit @ b'0'..=b'9' => Some(digit - b'0'),
        digit @ b'a'..=b'f' => Some(digit - b'a' + 10),
        digit @ b'A'..=b'F' => Some(digit - b'A' + 10),
        _ => None,
    }
}

/// Decode pairs of digits up to the first one that is invalid.
pub(crate) fn decode_hex(units: &[u16]) -> Vec<u8> {
    let (pairs, _) = units.as_chunks::<2>();
    pairs.iter().map_while(|pair| Some(hex_digit(pair[0])? * 16 + hex_digit(pair[1])?)).collect()
}

pub(crate) fn from_hex(text: &JsString<'_>) -> Result<Vec<u8>> {
    with_code_units(text, decode_hex)
}

#[cfg(test)]
mod tests {
    use super::{from_base64, JsString};
    use crate::engine::Engine;

    #[test]
    fn base64_input_is_read_as_leniently_as_in_node() {
        let engine = Engine::new().unwrap();
        engine.context().with(|ctx| {
            let decode = |text| from_base64(&JsString::from_str(ctx.clone(), text).unwrap()).unwrap();
            assert_eq!(decode("Z!m_\n="), [102, 111]);
            assert!(decode("Z").is_empty());
        });
    }
}
