//! `internalBinding('zlib')`: the zlib, Brotli and Zstandard streams.
//!
//! A `Codec` takes one step at a time, from an input range to an output range.
//! The bootstrap script wraps it in the handle classes that Node expects.

use brotli::{
    enc::{
        encode::{BrotliEncoderOperation, BrotliEncoderParameter, BrotliEncoderStateStruct},
        StandardAlloc,
    },
    BrotliDecompressStream, BrotliResult, BrotliState,
};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
use rquickjs::{convert::List, function::Opt, Class, Ctx, IntoJs, Object, Result, Value};
use zstd_safe::{CCtx, CParameter, DCtx, DParameter, InBuffer, OutBuffer, ResetDirective};

use super::{functions, plain_class};
use crate::{
    js::{
        number::{to_u32, to_u64},
        object,
    },
    node::bytes,
};

// The modes that Node's library passes.
const DEFLATE: i32 = 1;
const INFLATE: i32 = 2;
const GZIP: i32 = 3;
const GUNZIP: i32 = 4;
const DEFLATERAW: i32 = 5;
const INFLATERAW: i32 = 6;
const UNZIP: i32 = 7;
const BROTLI_DECODE: i32 = 8;
const BROTLI_ENCODE: i32 = 9;
const ZSTD_COMPRESS: i32 = 10;
const ZSTD_DECOMPRESS: i32 = 11;

/// The flush values that end a stream.
const Z_FINISH: i32 = 4;
const BROTLI_FINISH: i32 = 2;
const ZSTD_END: i32 = 2;

/// The first bytes of a Zstandard frame.
const ZSTD_MAGIC: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];

/// A parameter that the caller left out.
const UNSET: u32 = u32::MAX;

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

    fn zstd(code: zstd_safe::ErrorCode) -> Self {
        // The library returns errors as negative sizes.
        let number = i32::try_from(0usize.wrapping_sub(code)).unwrap_or_default();
        let name = match number {
            10 => "prefix_unknown",
            12 => "version_unsupported",
            14 => "frameParameter_unsupported",
            16 => "frameParameter_windowTooLarge",
            20 => "corruption_detected",
            22 => "checksum_wrong",
            30 => "dictionary_corrupted",
            32 => "dictionary_wrong",
            40 => "parameter_unsupported",
            42 => "parameter_outOfBound",
            64 => "memory_allocation",
            70 => "dstSize_tooSmall",
            72 => "srcSize_wrong",
            _ => "GENERIC",
        };
        Self::new(zstd_safe::get_error_name(code), number, &format!("ZSTD_error_{name}"))
    }
}

type Step = std::result::Result<(usize, usize), Failure>;
type Brotli = BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>;

/// What a stream was opened with, kept so that it can start again.
#[derive(Clone, Default)]
struct Settings {
    mode: i32,
    level: i32,
    window_bits: u8,
    /// Numbered parameters of Brotli and Zstandard.
    parameters: Vec<u32>,
    source_size: Option<u64>,
    dictionary: Vec<u8>,
    one_member: bool,
}

enum State {
    Deflate(Compress),
    Inflate(Box<Decompress>),
    /// The first bytes decide between gzip and zlib.
    Undecided,
    BrotliEncoder(Box<BrotliEncoderStateStruct<StandardAlloc>>),
    BrotliDecoder(Box<Brotli>),
    ZstdEncoder(CCtx<'static>),
    ZstdDecoder(DCtx<'static>),
}

struct Codec {
    settings: Settings,
    state: State,
}

fn compression(level: i32) -> Compression {
    u32::try_from(level).map_or(Compression::default(), Compression::new)
}

impl Settings {
    fn open(&self) -> std::result::Result<State, Failure> {
        let bits = self.window_bits;
        Ok(match self.mode {
            DEFLATE | DEFLATERAW | GZIP => {
                let mut state = match self.mode {
                    GZIP => Compress::new_gzip(compression(self.level), bits),
                    mode => Compress::new_with_window_bits(compression(self.level), mode == DEFLATE, bits),
                };
                if !self.dictionary.is_empty() && self.mode != GZIP {
                    state.set_dictionary(&self.dictionary).map_err(|_| Failure::initialization())?;
                }
                State::Deflate(state)
            }
            GUNZIP => State::Inflate(Box::new(Decompress::new_gzip(bits))),
            INFLATE => State::Inflate(Box::new(Decompress::new_with_window_bits(true, bits))),
            INFLATERAW => {
                let mut state = Decompress::new_with_window_bits(false, bits);
                if !self.dictionary.is_empty() {
                    state.set_dictionary(&self.dictionary).map_err(|_| Failure::initialization())?;
                }
                State::Inflate(Box::new(state))
            }
            UNZIP => State::Undecided,
            BROTLI_ENCODE => self.brotli_encoder()?,
            BROTLI_DECODE if self.dictionary.is_empty() => {
                let allocator = StandardAlloc::default;
                State::BrotliDecoder(Box::new(BrotliState::new(allocator(), allocator(), allocator())))
            }
            ZSTD_COMPRESS => self.zstd_encoder()?,
            ZSTD_DECOMPRESS => self.zstd_decoder()?,
            _ => return Err(Failure::initialization()),
        })
    }

    /// The parameters that the caller set, with their numbers.
    fn chosen(&self) -> impl Iterator<Item = (usize, u32)> + '_ {
        self.parameters.iter().copied().enumerate().filter(|&(_, value)| value != UNSET)
    }

    fn brotli_encoder(&self) -> std::result::Result<State, Failure> {
        use BrotliEncoderParameter as Parameter;
        if !self.dictionary.is_empty() {
            return Err(Failure::initialization());
        }
        let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());
        for (number, value) in self.chosen() {
            let parameter = match number {
                0 => Parameter::BROTLI_PARAM_MODE,
                1 => Parameter::BROTLI_PARAM_QUALITY,
                2 => Parameter::BROTLI_PARAM_LGWIN,
                3 => Parameter::BROTLI_PARAM_LGBLOCK,
                4 => Parameter::BROTLI_PARAM_DISABLE_LITERAL_CONTEXT_MODELING,
                5 => Parameter::BROTLI_PARAM_SIZE_HINT,
                6 => Parameter::BROTLI_PARAM_LARGE_WINDOW,
                // The library chooses the distance parameters itself. They
                // only affect how well the data compresses.
                _ => continue,
            };
            state.set_parameter(parameter, value);
        }
        Ok(State::BrotliEncoder(Box::new(state)))
    }

    fn zstd_encoder(&self) -> std::result::Result<State, Failure> {
        let mut state = CCtx::try_create().ok_or_else(Failure::initialization)?;
        for (number, value) in self.chosen() {
            let parameter = match number {
                100 => CParameter::CompressionLevel(value.cast_signed()),
                101 => CParameter::WindowLog(value),
                102 => CParameter::HashLog(value),
                103 => CParameter::ChainLog(value),
                104 => CParameter::SearchLog(value),
                105 => CParameter::MinMatch(value),
                106 => CParameter::TargetLength(value),
                160 => CParameter::EnableLongDistanceMatching(value != 0),
                161 => CParameter::LdmHashLog(value),
                162 => CParameter::LdmMinMatch(value),
                163 => CParameter::LdmBucketSizeLog(value),
                164 => CParameter::LdmHashRateLog(value),
                200 => CParameter::ContentSizeFlag(value != 0),
                201 => CParameter::ChecksumFlag(value != 0),
                202 => CParameter::DictIdFlag(value != 0),
                // The strategy and worker count only affect speed and size.
                _ => continue,
            };
            state.set_parameter(parameter).map_err(Failure::zstd)?;
        }
        if self.source_size.is_some() {
            state.set_pledged_src_size(self.source_size).map_err(Failure::zstd)?;
        }
        if !self.dictionary.is_empty() {
            state.load_dictionary(&self.dictionary).map_err(Failure::zstd)?;
        }
        Ok(State::ZstdEncoder(state))
    }

    fn zstd_decoder(&self) -> std::result::Result<State, Failure> {
        const WINDOW_LOG_MAX: usize = 100;
        let mut state = DCtx::try_create().ok_or_else(Failure::initialization)?;
        if let Some((_, value)) = self.chosen().find(|&(number, _)| number == WINDOW_LOG_MAX) {
            state.set_parameter(DParameter::WindowLogMax(value)).map_err(Failure::zstd)?;
        }
        if !self.dictionary.is_empty() {
            state.load_dictionary(&self.dictionary).map_err(Failure::zstd)?;
        }
        Ok(State::ZstdDecoder(state))
    }
}

/// A count of bytes in a buffer, which the library reports as a `u64`.
fn to_size(count: u64) -> usize {
    usize::try_from(count).expect("a count within a buffer")
}

fn deflate(state: &mut Compress, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
    let before = (state.total_in(), state.total_out());
    let mode = match flush {
        0 => FlushCompress::None,
        1 => FlushCompress::Partial,
        3 => FlushCompress::Full,
        Z_FINISH => FlushCompress::Finish,
        _ => FlushCompress::Sync,
    };
    let status = state.compress(input, output, mode).map_err(|_| Failure::new("Zlib error", -2, "Z_STREAM_ERROR"))?;
    let used = (to_size(state.total_in() - before.0), to_size(state.total_out() - before.1));
    if flush == Z_FINISH && status != Status::StreamEnd && used.1 < output.len() {
        return Err(Failure::truncated());
    }
    Ok(used)
}

fn compress_brotli(
    state: &mut BrotliEncoderStateStruct<StandardAlloc>,
    flush: i32,
    input: &[u8],
    output: &mut [u8],
) -> Step {
    let operation = match flush {
        0 => BrotliEncoderOperation::BROTLI_OPERATION_PROCESS,
        1 => BrotliEncoderOperation::BROTLI_OPERATION_FLUSH,
        BROTLI_FINISH => BrotliEncoderOperation::BROTLI_OPERATION_FINISH,
        _ => BrotliEncoderOperation::BROTLI_OPERATION_EMIT_METADATA,
    };
    let (mut left, mut read, mut room, mut written) = (input.len(), 0, output.len(), 0);
    let done = state.compress_stream(
        operation,
        &mut left,
        input,
        &mut read,
        &mut room,
        output,
        &mut written,
        &mut None,
        &mut |_, _, _, _| (),
    );
    if done {
        Ok((read, written))
    } else {
        Err(Failure::new("Compression failed", -1, "ERR_BROTLI_COMPRESSION_FAILED"))
    }
}

fn decompress_brotli(state: &mut Brotli, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
    let (mut left, mut read, mut room, mut written) = (input.len(), 0, output.len(), 0);
    let result = BrotliDecompressStream(&mut left, &mut read, input, &mut room, &mut written, output, &mut 0, state);
    match result {
        BrotliResult::ResultFailure => {
            let name = format!("{:?}", state.error_code);
            let name = name.strip_prefix("BROTLI_DECODER").unwrap_or(&name);
            Err(Failure::new("Decompression failed", state.error_code as i32, &format!("ERR_{name}")))
        }
        BrotliResult::NeedsMoreInput if flush == BROTLI_FINISH => Err(Failure::truncated()),
        _ => Ok((read, written)),
    }
}

impl Codec {
    /// Process some input. Returns how much input and output was used.
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        if matches!(self.state, State::Undecided) {
            let mode = match input {
                [] if flush == Z_FINISH => return Err(Failure::truncated()),
                [] => return Ok((0, 0)),
                [0x1f] | [0x1f, 0x8b, ..] => GUNZIP,
                _ => INFLATE,
            };
            self.settings.mode = mode;
            self.state = self.settings.open()?;
        }
        match &mut self.state {
            State::Deflate(state) => deflate(state, flush, input, output),
            State::Inflate(_) => self.inflate(flush, input, output),
            State::Undecided => Ok((0, 0)),
            State::BrotliEncoder(state) => compress_brotli(state, flush, input, output),
            State::BrotliDecoder(state) => decompress_brotli(state, flush, input, output),
            State::ZstdEncoder(state) => {
                use zstd_safe::zstd_sys::ZSTD_EndDirective as Directive;
                let directive = match flush {
                    0 => Directive::ZSTD_e_continue,
                    1 => Directive::ZSTD_e_flush,
                    _ => Directive::ZSTD_e_end,
                };
                let (mut source, mut target) = (InBuffer::around(input), OutBuffer::around(output));
                state.compress_stream2(&mut target, &mut source, directive).map_err(Failure::zstd)?;
                Ok((source.pos(), target.pos()))
            }
            State::ZstdDecoder(state) => {
                let (mut source, mut target) = (InBuffer::around(input), OutBuffer::around(output));
                let expected = loop {
                    let expected = state.decompress_stream(&mut target, &mut source).map_err(Failure::zstd)?;
                    let rest = &input[source.pos()..];
                    if expected != 0 || self.settings.one_member || !rest.starts_with(ZSTD_MAGIC) {
                        break expected;
                    }
                };
                if flush == ZSTD_END && expected != 0 && target.pos() < target.capacity() {
                    return Err(Failure::truncated());
                }
                Ok((source.pos(), target.pos()))
            }
        }
    }

    fn inflate(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let mode = if flush == Z_FINISH { FlushDecompress::Finish } else { FlushDecompress::Sync };
        let (mut read, mut written) = (0, 0);
        loop {
            let State::Inflate(state) = &mut self.state else { return Ok((read, written)) };
            let before = (state.total_in(), state.total_out());
            let result = state.decompress(&input[read..], &mut output[written..], mode);
            read += to_size(state.total_in() - before.0);
            written += to_size(state.total_out() - before.1);
            let status = match result {
                Ok(status) => status,
                Err(error) if error.needs_dictionary().is_some() => {
                    if self.settings.dictionary.is_empty() {
                        return Err(Failure::new("Missing dictionary", 2, "Z_NEED_DICT"));
                    }
                    if state.set_dictionary(&self.settings.dictionary).is_err() {
                        return Err(Failure::new("Bad dictionary", 2, "Z_NEED_DICT"));
                    }
                    continue;
                }
                Err(error) => return Err(Failure::new(error.message().unwrap_or("Zlib error"), -3, "Z_DATA_ERROR")),
            };
            // A gzip file can hold several members. Zeros after the last one
            // are padding.
            let another = self.settings.mode == GUNZIP && !self.settings.one_member;
            if status == Status::StreamEnd && another && input.get(read).is_some_and(|&byte| byte != 0) {
                self.state = self.settings.open()?;
                continue;
            }
            if status != Status::StreamEnd && flush == Z_FINISH && written < output.len() {
                return Err(Failure::truncated());
            }
            return Ok((read, written));
        }
    }
}

plain_class!(Codec, Writable);

fn failure_value<'js>(ctx: &Ctx<'js>, failure: Failure) -> Result<Value<'js>> {
    object!(ctx; "message" => failure.message, "errno" => failure.errno, "code" => failure.code).into_js(ctx)
}

/// Open a stream. Returns the stream, or an object that describes the error.
fn open<'js>(ctx: Ctx<'js>, options: Object<'js>) -> Result<Value<'js>> {
    let bytes = |name: &str| -> Result<Vec<u8>> {
        match options.get::<_, Option<Value>>(name)? {
            Some(value) => bytes::to_vec(&value),
            None => Ok(Vec::new()),
        }
    };
    let settings = Settings {
        mode: options.get("mode")?,
        level: options.get::<_, Option<i32>>("level")?.unwrap_or(-1),
        // zlib raises the smallest window itself. Zero means the window in
        // the header, and the largest window reads them all.
        window_bits: match options.get::<_, Option<u8>>("windowBits")?.unwrap_or_default() {
            0 => 15,
            bits => bits.clamp(9, 15),
        },
        parameters: options.get::<_, Option<Vec<u32>>>("parameters")?.unwrap_or_default(),
        source_size: options.get::<_, Option<f64>>("sourceSize")?.map(to_u64),
        dictionary: bytes("dictionary")?,
        one_member: options.get::<_, Option<bool>>("oneMember")?.unwrap_or_default(),
    };
    match settings.open() {
        Ok(state) => Class::instance(ctx.clone(), Codec { settings, state })?.into_js(&ctx),
        Err(failure) => failure_value(&ctx, failure),
    }
}

/// Take one step. Stores the unused output and input in `state`, and returns
/// an object that describes the error, if any.
fn write<'js>(
    ctx: Ctx<'js>,
    codec: Class<'js, Codec>,
    flush: i32,
    List(input): List<(Value<'js>, usize, usize)>,
    List(output): List<(Value<'js>, usize, usize)>,
) -> Result<Value<'js>> {
    let mut codec = codec.try_borrow_mut()?;
    let result = bytes::read_and_write(&input.0, &output.0, |source, target| {
        let source = &source[super::fs::range(source.len(), input.1, input.2)];
        let range = super::fs::range(target.len(), output.1, output.2);
        codec.step(flush, source, &mut target[range])
    })?;
    match result {
        Ok((read, written)) => {
            vec![output.2.saturating_sub(written) as f64, input.2.saturating_sub(read) as f64].into_js(&ctx)
        }
        Err(failure) => failure_value(&ctx, failure),
    }
}

fn reset(codec: Class<'_, Codec>) -> Result<bool> {
    let mut codec = codec.try_borrow_mut()?;
    if let State::ZstdEncoder(state) = &mut codec.state {
        return Ok(state.reset(ResetDirective::SessionOnly).is_ok());
    }
    let Ok(state) = codec.settings.open() else { return Ok(false) };
    codec.state = state;
    Ok(true)
}

fn set_level(codec: Class<'_, Codec>, level: i32) -> Result<()> {
    let mut codec = codec.try_borrow_mut()?;
    codec.settings.level = level;
    if let State::Deflate(state) = &mut codec.state {
        // The caller flushed the stream, so this cannot fail for lack of room.
        let _ = state.set_level(compression(level));
    }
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
