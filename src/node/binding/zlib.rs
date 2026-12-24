//! `internalBinding('zlib')`: the zlib, Brotli and Zstandard streams.
//!
//! A stream takes one step at a time, from an input range to an output range.
//! `js/binding/zlib.js` wraps it in the handle classes that Node expects.

use rquickjs::{convert::List, function::Opt, Class, Ctx, IntoJs, Object, Result, Value};

use super::functions;
use crate::{
    js::{
        number::{to_u32, to_u64},
        object,
    },
    node::bytes,
};

mod brotli;
mod deflate;
mod zstd;

use deflate::{Deflater, Format, Inflater};

struct Failure {
    message: String,
    errno: i32,
    code: String,
}

impl Failure {
    fn new(message: &str, errno: i32, code: &str) -> Self {
        Self { message: message.to_owned(), errno, code: code.to_owned() }
    }

    fn truncated() -> Self {
        Self::new("unexpected end of file", -5, "Z_BUF_ERROR")
    }

    fn initialization() -> Self {
        Self::new("Initialization failed", -1, "ERR_ZLIB_INITIALIZATION_FAILED")
    }
}

impl<'js> IntoJs<'js> for Failure {
    fn into_js(self, ctx: &Ctx<'js>) -> Result<Value<'js>> {
        object!(ctx; "message" => self.message, "errno" => self.errno, "code" => self.code).into_js(ctx)
    }
}

type Attempt<T> = std::result::Result<T, Failure>;
/// How much input and output a step used.
type Step = Attempt<(usize, usize)>;

trait Stream {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step;
    /// Start again with the same options.
    fn reset(&mut self) -> Attempt<()>;
    /// Only zlib can change the level of an open stream.
    fn set_level(&mut self, _level: i32) {}
}

/// Numbered parameters of Brotli and Zstandard.
struct Parameters(Vec<u32>);

impl Parameters {
    /// The parameters that the caller set, with their numbers.
    fn chosen(&self) -> impl Iterator<Item = (usize, u32)> + '_ {
        const UNSET: u32 = u32::MAX;
        self.0.iter().copied().enumerate().filter(|&(_, value)| value != UNSET)
    }
}

struct Codec(Box<dyn Stream>);

crate::js::native_class!('static Codec, Writable);

/// Create a stream for one of the modes in Node's `zlib.constants`.
fn create(options: &Object<'_>) -> Result<Attempt<Box<dyn Stream>>> {
    fn boxed(stream: Attempt<impl Stream + 'static>) -> Attempt<Box<dyn Stream>> {
        stream.map(|stream| Box::new(stream) as _)
    }
    let level = options.get::<_, Option<i32>>("level")?.unwrap_or(-1);
    // zlib raises the smallest window itself. Zero means the window in the
    // header, and the largest window reads them all.
    let window_bits = match options.get::<_, Option<u8>>("windowBits")?.unwrap_or_default() {
        0 => 15,
        bits => bits.clamp(9, 15),
    };
    let parameters = Parameters(options.get::<_, Option<_>>("parameters")?.unwrap_or_default());
    let source_size = options.get::<_, Option<f64>>("sourceSize")?.map(to_u64);
    let dictionary = options.get::<_, Option<Value>>("dictionary")?.map(|value| bytes::to_vec(&value)).transpose()?;
    let dictionary = dictionary.unwrap_or_default();
    let once = options.get::<_, Option<bool>>("oneMember")?.unwrap_or_default();
    Ok(match options.get("mode")? {
        1 => boxed(Deflater::new(Format::Zlib, level, window_bits, dictionary)),
        2 => boxed(Inflater::new(Format::Zlib, window_bits, dictionary, once)),
        3 => boxed(Deflater::new(Format::Gzip, level, window_bits, dictionary)),
        4 => boxed(Inflater::new(Format::Gzip, window_bits, dictionary, once)),
        5 => boxed(Deflater::new(Format::Raw, level, window_bits, dictionary)),
        6 => boxed(Inflater::new(Format::Raw, window_bits, dictionary, once)),
        7 => boxed(Inflater::new(Format::Unknown, window_bits, dictionary, once)),
        8 if dictionary.is_empty() => boxed(Ok(brotli::Decoder::new())),
        9 if dictionary.is_empty() => boxed(Ok(brotli::Encoder::new(parameters))),
        10 => boxed(zstd::Encoder::new(&parameters, source_size, &dictionary)),
        11 => boxed(zstd::Decoder::new(&parameters, &dictionary, once)),
        _ => Err(Failure::initialization()),
    })
}

/// Open a stream. Returns the stream, or an object that describes the error.
fn open<'js>(ctx: Ctx<'js>, options: Object<'js>) -> Result<Value<'js>> {
    match create(&options)? {
        Ok(stream) => Class::instance(ctx.clone(), Codec(stream))?.into_js(&ctx),
        Err(failure) => failure.into_js(&ctx),
    }
}

/// Take one step. Returns the unused output and input, or an object that
/// describes the error.
fn write<'js>(
    ctx: Ctx<'js>,
    codec: Class<'js, Codec>,
    flush: i32,
    List(input): List<(Value<'js>, usize, usize)>,
    List(output): List<(Value<'js>, usize, usize)>,
) -> Result<Value<'js>> {
    let mut codec = codec.try_borrow_mut()?;
    let result = bytes::read_and_write(&input.0, &output.0, |source, target| {
        let source = &source[bytes::range(source.len(), input.1, input.2)];
        let range = bytes::range(target.len(), output.1, output.2);
        codec.0.step(flush, source, &mut target[range])
    })?;
    match result {
        Ok((read, written)) => {
            vec![output.2.saturating_sub(written) as f64, input.2.saturating_sub(read) as f64].into_js(&ctx)
        }
        Err(failure) => failure.into_js(&ctx),
    }
}

fn reset(codec: Class<'_, Codec>) -> Result<bool> {
    Ok(codec.try_borrow_mut()?.0.reset().is_ok())
}

fn set_level(codec: Class<'_, Codec>, level: i32) -> Result<()> {
    codec.try_borrow_mut()?.0.set_level(level);
    Ok(())
}

fn crc32(data: Value<'_>, Opt(start): Opt<f64>) -> Result<f64> {
    let mut checksum = crc32fast::Hasher::new_with_initial(to_u32(start.unwrap_or_default()));
    match data.as_string() {
        Some(text) => checksum.update(text.to_string_lossy()?.as_bytes()),
        None => bytes::read(&data, |data| checksum.update(data))?,
    }
    Ok(checksum.finalize().into())
}

pub(super) fn zlib<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "openCodec" => open;
        "writeCodec" => write;
        "resetCodec" => reset;
        "setLevel" => set_level;
        "crc32" => crc32;
    );
    Ok(())
}
