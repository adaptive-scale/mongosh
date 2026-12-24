//! Brotli streams.

use brotli::{
    enc::{
        encode::{BrotliEncoderOperation, BrotliEncoderParameter as Parameter, BrotliEncoderStateStruct},
        StandardAlloc,
    },
    BrotliDecompressStream, BrotliResult, BrotliState,
};

use super::{Attempt, Failure, Parameters, Step, Stream};

/// The flush value that ends a stream.
const FINISH: i32 = 2;

type EncoderState = BrotliEncoderStateStruct<StandardAlloc>;
type DecoderState = BrotliState<StandardAlloc, StandardAlloc, StandardAlloc>;

pub(super) struct Encoder {
    parameters: Parameters,
    state: Box<EncoderState>,
}

impl Encoder {
    pub(super) fn new(parameters: Parameters) -> Self {
        let state = Self::open(&parameters);
        Self { parameters, state }
    }

    fn open(parameters: &Parameters) -> Box<EncoderState> {
        let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());
        for (number, value) in parameters.chosen() {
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
        Box::new(state)
    }
}

impl Stream for Encoder {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let operation = match flush {
            0 => BrotliEncoderOperation::BROTLI_OPERATION_PROCESS,
            1 => BrotliEncoderOperation::BROTLI_OPERATION_FLUSH,
            FINISH => BrotliEncoderOperation::BROTLI_OPERATION_FINISH,
            _ => BrotliEncoderOperation::BROTLI_OPERATION_EMIT_METADATA,
        };
        let (mut left, mut read, mut room, mut written) = (input.len(), 0, output.len(), 0);
        let done = self.state.compress_stream(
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

    fn reset(&mut self) -> Attempt<()> {
        self.state = Self::open(&self.parameters);
        Ok(())
    }
}

pub(super) struct Decoder(Box<DecoderState>);

impl Decoder {
    pub(super) fn new() -> Self {
        let allocator = StandardAlloc::default;
        Self(Box::new(BrotliState::new(allocator(), allocator(), allocator())))
    }
}

impl Stream for Decoder {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let (mut left, mut read, mut room, mut written) = (input.len(), 0, output.len(), 0);
        let state = &mut *self.0;
        match BrotliDecompressStream(&mut left, &mut read, input, &mut room, &mut written, output, &mut 0, state) {
            BrotliResult::ResultFailure => {
                let name = format!("{:?}", state.error_code);
                let name = name.strip_prefix("BROTLI_DECODER").unwrap_or(&name);
                Err(Failure::new("Decompression failed", state.error_code as i32, &format!("ERR_{name}")))
            }
            BrotliResult::NeedsMoreInput if flush == FINISH => Err(Failure::truncated()),
            _ => Ok((read, written)),
        }
    }

    fn reset(&mut self) -> Attempt<()> {
        *self = Self::new();
        Ok(())
    }
}
