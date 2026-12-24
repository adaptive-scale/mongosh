//! `internalBinding('string_decoder')`: text that arrives in pieces.

use rquickjs::{Ctx, IntoJs, Object, Result, Value};

use super::functions;
use crate::node::{bytes, encoding::Encoding};

// The state that Node.js keeps in the first bytes of a decoder's buffer.
const BUFFERED: usize = 5;
const MISSING: usize = 4;
const FIELD: usize = 6;
const STATE_SIZE: usize = 7;

/// How many bytes at the end of `bytes` start a sequence that is not complete,
/// and how many more it needs.
fn incomplete(encoding: Encoding, bytes: &[u8]) -> (u8, u8) {
    match encoding {
        Encoding::Utf8 => {
            for (back, &byte) in (1..=3).zip(bytes.iter().rev()) {
                let needed = match byte {
                    0x80..=0xbf => continue,
                    0xc2..=0xdf => 2,
                    0xe0..=0xef => 3,
                    0xf0..=0xf4 => 4,
                    _ => 1,
                };
                if needed <= back {
                    return (0, 0);
                }
                // A sequence that is already invalid does not wait for more bytes.
                let tail = &bytes[bytes.len() - usize::from(back)..];
                let valid = std::str::from_utf8(tail).is_err_and(|error| error.error_len().is_none());
                return if valid { (back, needed - back) } else { (0, 0) };
            }
            (0, 0)
        }
        Encoding::Utf16le => {
            if bytes.len() % 2 == 1 {
                return (1, 1);
            }
            match bytes.last() {
                Some(0xd8..=0xdb) => (2, 2),
                _ => (0, 0),
            }
        }
        Encoding::Base64 | Encoding::Base64Url => match bytes.len() % 3 {
            0 => (0, 0),
            1 => (1, 2),
            _ => (2, 1),
        },
        _ => (0, 0),
    }
}

fn decode<'js>(ctx: Ctx<'js>, state: Value<'js>, input: Value<'js>) -> Result<Value<'js>> {
    let (encoding, mut data) = bytes::read(&state, |state| {
        (Encoding::from_index(state[FIELD].into()), state[..usize::from(state[BUFFERED]).min(MISSING)].to_vec())
    })?;
    bytes::read(&input, |input| data.extend_from_slice(input))?;
    let (held, missing) = incomplete(encoding, &data);
    let rest = data.split_off(data.len() - usize::from(held));
    bytes::write(&state, |state| {
        state[..rest.len()].copy_from_slice(&rest);
        state[BUFFERED] = held;
        state[MISSING] = missing;
    })?;
    encoding.decode(&data).into_js(&ctx)
}

fn flush<'js>(ctx: Ctx<'js>, state: Value<'js>) -> Result<Value<'js>> {
    let (encoding, mut rest) = bytes::write(&state, |state| {
        let rest = state[..usize::from(state[BUFFERED]).min(MISSING)].to_vec();
        state[BUFFERED] = 0;
        state[MISSING] = 0;
        (Encoding::from_index(state[FIELD].into()), rest)
    })?;
    if encoding == Encoding::Utf16le && rest.len() % 2 == 1 {
        rest.pop();
    }
    encoding.decode(&rest).into_js(&ctx)
}

pub(super) fn string_decoder<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    binding.set("encodings", Encoding::NAMES.to_vec())?;
    for (name, value) in [
        ("kIncompleteCharactersStart", 0),
        ("kIncompleteCharactersEnd", MISSING),
        ("kMissingBytes", MISSING),
        ("kBufferedBytes", BUFFERED),
        ("kEncodingField", FIELD),
        ("kNumFields", STATE_SIZE),
        ("kSize", STATE_SIZE),
    ] {
        binding.set(name, value)?;
    }
    functions!(ctx, binding; "decode" => decode; "flush" => flush;);
    Ok(())
}
