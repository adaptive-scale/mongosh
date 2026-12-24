//! The string encodings of `Buffer`.

use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine as _,
};
use rquickjs::{Ctx, IntoJs, Object, Result, Value};

use super::bytes;
use crate::js::text;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Encoding {
    Ascii,
    Utf8,
    Base64,
    Utf16le,
    Latin1,
    Hex,
    Buffer,
    Base64Url,
}

/// Text in the representation that is cheapest to hand to the engine.
#[derive(Debug, PartialEq)]
pub(crate) enum Text {
    Utf8(String),
    /// UTF-16 may hold lone surrogates, which Rust strings cannot.
    Utf16(Vec<u16>),
}

impl<'js> IntoJs<'js> for Text {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        match self {
            Self::Utf8(text) => text.into_js(ctx),
            Self::Utf16(units) => match String::from_utf16(&units) {
                Ok(text) => text.into_js(ctx),
                Err(_) => text::from_code_units(ctx, &units),
            },
        }
    }
}

impl Encoding {
    /// In the order of Node's `enum encoding`.
    pub(crate) const NAMES: [&'static str; 8] =
        ["ascii", "utf8", "base64", "utf16le", "latin1", "hex", "buffer", "base64url"];

    pub(crate) fn from_index(index: i32) -> Self {
        match index {
            0 => Self::Ascii,
            2 => Self::Base64,
            3 => Self::Utf16le,
            4 => Self::Latin1,
            5 => Self::Hex,
            6 => Self::Buffer,
            7 => Self::Base64Url,
            _ => Self::Utf8,
        }
    }

    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "utf8" | "utf-8" => Self::Utf8,
            "ucs2" | "ucs-2" | "utf16le" | "utf-16le" => Self::Utf16le,
            "latin1" | "binary" => Self::Latin1,
            "ascii" => Self::Ascii,
            "base64" => Self::Base64,
            "base64url" => Self::Base64Url,
            "hex" => Self::Hex,
            "buffer" => Self::Buffer,
            _ => return None,
        })
    }

    /// The encoding that a script named, or UTF-8.
    pub(crate) fn from_name(name: Option<&Value<'_>>) -> Self {
        let name = name.and_then(Value::as_string).and_then(|name| name.to_string().ok());
        name.and_then(|name| Self::parse(&name)).unwrap_or(Self::Utf8)
    }

    /// The text that a `Buffer` with these bytes shows in this encoding.
    pub(crate) fn decode(self, bytes: &[u8]) -> Text {
        Text::Utf8(match self {
            Self::Utf8 | Self::Buffer => String::from_utf8_lossy(bytes).into_owned(),
            Self::Ascii => bytes.iter().map(|byte| char::from(byte & 0x7f)).collect(),
            Self::Latin1 => bytes.iter().copied().map(char::from).collect(),
            Self::Hex => hex::encode(bytes),
            Self::Base64 => STANDARD.encode(bytes),
            Self::Base64Url => URL_SAFE_NO_PAD.encode(bytes),
            Self::Utf16le => {
                return Text::Utf16(bytes.as_chunks().0.iter().map(|&pair| u16::from_le_bytes(pair)).collect())
            }
        })
    }

    /// The bytes of a string in this encoding, or those of a buffer.
    pub(crate) fn bytes_of(self, value: &Value<'_>) -> Result<Vec<u8>> {
        match value.as_string() {
            Some(text) => text::with_code_units(text, |units| self.encode(units)),
            None => bytes::to_vec(value),
        }
    }

    /// Bytes as Node's library expects them: text, or a Buffer.
    pub(crate) fn to_value<'js>(self, ctx: &Ctx<'js>, data: Vec<u8>) -> Result<Value<'js>> {
        if self != Self::Buffer {
            return self.decode(&data).into_js(ctx);
        }
        // A Buffer is a Uint8Array with another prototype.
        let buffer: Object = super::internal(ctx, "internal/buffer")?;
        let array = bytes::array(ctx, data)?;
        array.as_object().set_prototype(Some(&buffer.get::<_, Object>("FastBuffer")?.get("prototype")?))?;
        array.into_js(ctx)
    }

    pub(crate) fn encode(self, units: &[u16]) -> Vec<u8> {
        self.encode_partial(units, usize::MAX)
    }

    /// Encode text, keeping only the whole characters that fit in `limit` bytes.
    pub(crate) fn encode_partial(self, units: &[u16], limit: usize) -> Vec<u8> {
        let mut output = match self {
            Self::Utf8 | Self::Buffer => return encode_utf8(units, limit),
            Self::Ascii | Self::Latin1 => units.iter().take(limit).map(|&unit| unit.to_le_bytes()[0]).collect(),
            Self::Utf16le => units.iter().take(limit / 2).flat_map(|unit| unit.to_le_bytes()).collect(),
            Self::Base64 | Self::Base64Url => text::decode_base64(units),
            Self::Hex => text::decode_hex(units),
        };
        output.truncate(limit);
        output
    }
}

fn encode_utf8(units: &[u16], limit: usize) -> Vec<u8> {
    let mut output = Vec::with_capacity(units.len().min(limit));
    let mut encoded = [0; 4];
    for character in char::decode_utf16(units.iter().copied()) {
        let bytes = character.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut encoded).as_bytes();
        if output.len() + bytes.len() > limit {
            break;
        }
        output.extend_from_slice(bytes);
    }
    output
}

pub(crate) fn utf8_length(units: &[u16]) -> usize {
    char::decode_utf16(units.iter().copied())
        .map(|character| character.unwrap_or(char::REPLACEMENT_CHARACTER).len_utf8())
        .sum()
}
