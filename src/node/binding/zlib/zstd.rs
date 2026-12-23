//! Zstandard streams.

use zstd_safe::{
    zstd_sys::ZSTD_EndDirective as Directive, CCtx, CParameter, DCtx, DParameter, InBuffer, OutBuffer, ResetDirective,
};

use super::{Attempt, Failure, Parameters, Step, Stream};

/// The first bytes of a frame.
const MAGIC: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];
/// The flush value that ends a stream.
const END: i32 = 2;

fn failure(code: zstd_safe::ErrorCode) -> Failure {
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
    Failure::new(zstd_safe::get_error_name(code), number, &format!("ZSTD_error_{name}"))
}

pub(super) struct Encoder(CCtx<'static>);

impl Encoder {
    pub(super) fn new(parameters: &Parameters, source_size: Option<u64>, dictionary: &[u8]) -> Attempt<Self> {
        let mut state = CCtx::try_create().ok_or_else(Failure::initialization)?;
        for (number, value) in parameters.chosen() {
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
            state.set_parameter(parameter).map_err(failure)?;
        }
        if source_size.is_some() {
            state.set_pledged_src_size(source_size).map_err(failure)?;
        }
        if !dictionary.is_empty() {
            state.load_dictionary(dictionary).map_err(failure)?;
        }
        Ok(Self(state))
    }
}

impl Stream for Encoder {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let directive = match flush {
            0 => Directive::ZSTD_e_continue,
            1 => Directive::ZSTD_e_flush,
            _ => Directive::ZSTD_e_end,
        };
        let (mut source, mut target) = (InBuffer::around(input), OutBuffer::around(output));
        self.0.compress_stream2(&mut target, &mut source, directive).map_err(failure)?;
        Ok((source.pos(), target.pos()))
    }

    fn reset(&mut self) -> Attempt<()> {
        self.0.reset(ResetDirective::SessionOnly).map(|_| ()).map_err(failure)
    }
}

pub(super) struct Decoder {
    state: DCtx<'static>,
    /// Stop after the first frame, even if another one follows.
    one_frame: bool,
}

impl Decoder {
    pub(super) fn new(parameters: &Parameters, dictionary: &[u8], one_frame: bool) -> Attempt<Self> {
        const WINDOW_LOG_MAX: usize = 100;
        let mut state = DCtx::try_create().ok_or_else(Failure::initialization)?;
        if let Some((_, value)) = parameters.chosen().find(|&(number, _)| number == WINDOW_LOG_MAX) {
            state.set_parameter(DParameter::WindowLogMax(value)).map_err(failure)?;
        }
        if !dictionary.is_empty() {
            state.load_dictionary(dictionary).map_err(failure)?;
        }
        Ok(Self { state, one_frame })
    }
}

impl Stream for Decoder {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let (mut source, mut target) = (InBuffer::around(input), OutBuffer::around(output));
        let expected = loop {
            let expected = self.state.decompress_stream(&mut target, &mut source).map_err(failure)?;
            let rest = &input[source.pos()..];
            if expected != 0 || self.one_frame || !rest.starts_with(MAGIC) {
                break expected;
            }
        };
        if flush == END && expected != 0 && target.pos() < target.capacity() {
            return Err(Failure::truncated());
        }
        Ok((source.pos(), target.pos()))
    }

    fn reset(&mut self) -> Attempt<()> {
        self.state.reset(ResetDirective::SessionOnly).map(|_| ()).map_err(failure)
    }
}
