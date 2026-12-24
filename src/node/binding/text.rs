//! `internalBinding('encoding_binding')` and `internalBinding('icu')`:
//! `TextEncoder`, `TextDecoder`, `transcode()` and display widths.

use encoding_rs::{CoderResult, Decoder, DecoderResult, Encoding as Charset};
use rquickjs::{Class, Ctx, IntoJs, Object, Result, String as JsString, TypedArray, Value};
use unicode_width::UnicodeWidthStr;

use super::{functions, url};
use crate::{
    js::{
        number::to_index,
        text::{display_text, with_code_units},
    },
    node::{
        bytes,
        encoding::{Encoding, Text},
    },
};

const FLUSH: u32 = 1;
const FATAL: u32 = 2;
const IGNORE_BOM: u32 = 4;

/// The state of a `TextDecoder` between calls.
struct Converter {
    charset: &'static Charset,
    decoder: Decoder,
    flags: u32,
}

crate::js::native_class!('static Converter, Writable);

impl Converter {
    fn new(charset: &'static Charset, flags: u32) -> Self {
        let decoder = if flags & IGNORE_BOM == 0 {
            charset.new_decoder_with_bom_removal()
        } else {
            charset.new_decoder_without_bom_handling()
        };
        Self { charset, decoder, flags }
    }

    /// Returns None for invalid input in fatal mode.
    fn decode(&mut self, mut input: &[u8], last: bool) -> Option<String> {
        let mut output = String::new();
        loop {
            let fatal = self.flags & FATAL != 0;
            let room = if fatal {
                self.decoder.max_utf8_buffer_length_without_replacement(input.len())
            } else {
                self.decoder.max_utf8_buffer_length(input.len())
            };
            output.reserve(room?);
            let (read, done) = if fatal {
                match self.decoder.decode_to_string_without_replacement(input, &mut output, last) {
                    (DecoderResult::Malformed(..), _) => {
                        *self = Self::new(self.charset, self.flags);
                        return None;
                    }
                    (result, read) => (read, result == DecoderResult::InputEmpty),
                }
            } else {
                let (result, read, _) = self.decoder.decode_to_string(input, &mut output, last);
                (read, result == CoderResult::InputEmpty)
            };
            input = &input[read..];
            if done {
                break;
            }
        }
        if last {
            *self = Self::new(self.charset, self.flags);
        }
        Some(output)
    }
}

/// Encode as much text as fits. Returns the UTF-16 units read and the bytes written.
fn encode_into(units: &[u16], target: &mut [u8]) -> (u32, u32) {
    let (mut read, mut written) = (0, 0);
    let mut encoded = [0; 4];
    for character in char::decode_utf16(units.iter().copied()) {
        let character = character.unwrap_or(char::REPLACEMENT_CHARACTER);
        let bytes = character.encode_utf8(&mut encoded).as_bytes();
        let Some(room) = target.get_mut(written..written + bytes.len()) else { break };
        room.copy_from_slice(bytes);
        read += character.len_utf16();
        written += bytes.len();
    }
    (to_index(read), to_index(written))
}

/// Returns undefined for invalid input in fatal mode.
fn decode_utf8<'js>(ctx: Ctx<'js>, input: Value<'js>, ignore_bom: bool, fatal: bool) -> Result<Value<'js>> {
    let text = bytes::read(&input, |mut bytes| {
        if !ignore_bom {
            bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        }
        if fatal {
            std::str::from_utf8(bytes).ok().map(str::to_owned)
        } else {
            Some(String::from_utf8_lossy(bytes).into_owned())
        }
    })?;
    match text {
        Some(text) => text.into_js(&ctx),
        None => Ok(Value::new_undefined(ctx)),
    }
}

pub(super) fn encoding<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "encodeInto" => |ctx: Ctx<'js>, text: JsString<'js>, target: Value<'js>| -> Result<Value<'js>> {
            let (read, written) = with_code_units(&text, |units| bytes::write(&target, |target| encode_into(units, target)))??;
            vec![read, written].into_js(&ctx)
        };
        "encodeUtf8String" => |ctx: Ctx<'js>, text: JsString<'js>| -> Result<TypedArray<'js, u8>> {
            bytes::array(&ctx, with_code_units(&text, |units| Encoding::Utf8.encode(units))?)
        };
        "decodeUTF8" => decode_utf8;
        "toASCII" => url::to_ascii;
        "toUnicode" => url::to_unicode;
    );
    Ok(())
}

const ILLEGAL_ARGUMENT: i32 = 1;

fn transcode<'js>(ctx: Ctx<'js>, source: Value<'js>, from: String, to: String) -> Result<Value<'js>> {
    let supported = |name: &str| {
        Encoding::parse(name).filter(|encoding| {
            matches!(encoding, Encoding::Ascii | Encoding::Latin1 | Encoding::Utf8 | Encoding::Utf16le)
        })
    };
    let (Some(from), Some(to)) = (supported(&from), supported(&to)) else {
        return ILLEGAL_ARGUMENT.into_js(&ctx);
    };
    let units = match from.decode(&bytes::to_vec(&source)?) {
        Text::Utf8(text) => text.encode_utf16().collect(),
        Text::Utf16(units) => units,
    };
    let limit = match to {
        Encoding::Ascii => 0x7f,
        Encoding::Latin1 => 0xff,
        _ => return bytes::array(&ctx, to.encode(&units))?.into_js(&ctx),
    };
    // One question mark stands for each character that does not fit.
    let output = char::decode_utf16(units)
        .map(|character| {
            character.map_or(b'?', |character| if character as u32 <= limit { character as u8 } else { b'?' })
        })
        .collect();
    bytes::array(&ctx, output)?.into_js(&ctx)
}

pub(super) fn icu<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "icuErrName" => |code: i32| if code == ILLEGAL_ARGUMENT { "U_ILLEGAL_ARGUMENT_ERROR" } else { "U_ZERO_ERROR" };
        "transcode" => transcode;
        "getStringWidth" => |text: JsString<'js>| Ok::<_, rquickjs::Error>(display_text(&text)?.width());
        "getConverter" => |ctx: Ctx<'js>, name: String, flags: u32| -> Result<Value<'js>> {
            match Charset::for_label(name.as_bytes()) {
                Some(charset) => Ok(Class::instance(ctx, Converter::new(charset, flags))?.into_inner().into_value()),
                None => Ok(Value::new_undefined(ctx)),
            }
        };
        // Returns undefined for invalid input in fatal mode.
        "decode" => |ctx: Ctx<'js>, converter: Class<'js, Converter>, input: Value<'js>, flags: u32| -> Result<Value<'js>> {
            let mut converter = converter.try_borrow_mut()?;
            match bytes::read(&input, |input| converter.decode(input, flags & FLUSH != 0))? {
                Some(text) => text.into_js(&ctx),
                None => Ok(Value::new_undefined(ctx)),
            }
        };
    );
    Ok(())
}
