//! zlib, gzip and raw deflate streams.

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};

use super::{Attempt, Failure, Step, Stream};

/// The flush value that ends a stream.
const FINISH: i32 = 4;

/// What surrounds the compressed data.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Zlib,
    Gzip,
    Raw,
    /// The first bytes decide between gzip and zlib.
    Unknown,
}

fn compression(level: i32) -> Compression {
    u32::try_from(level).map_or(Compression::default(), Compression::new)
}

/// A count of bytes in a buffer, which the library reports as a `u64`.
fn to_size(count: u64) -> usize {
    usize::try_from(count).expect("a count within a buffer")
}

pub(super) struct Deflater {
    format: Format,
    level: i32,
    window_bits: u8,
    dictionary: Vec<u8>,
    state: Compress,
}

impl Deflater {
    pub(super) fn new(format: Format, level: i32, window_bits: u8, dictionary: Vec<u8>) -> Attempt<Self> {
        let state = match format {
            Format::Gzip => Compress::new_gzip(compression(level), window_bits),
            _ => Compress::new_with_window_bits(compression(level), format == Format::Zlib, window_bits),
        };
        let mut stream = Self { format, level, window_bits, dictionary, state };
        stream.use_dictionary()?;
        Ok(stream)
    }

    fn use_dictionary(&mut self) -> Attempt<()> {
        if !self.dictionary.is_empty() && self.format != Format::Gzip {
            self.state.set_dictionary(&self.dictionary).map_err(|_| Failure::initialization())?;
        }
        Ok(())
    }
}

impl Stream for Deflater {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        let before = (self.state.total_in(), self.state.total_out());
        let mode = match flush {
            0 => FlushCompress::None,
            1 => FlushCompress::Partial,
            3 => FlushCompress::Full,
            FINISH => FlushCompress::Finish,
            _ => FlushCompress::Sync,
        };
        let status =
            self.state.compress(input, output, mode).map_err(|_| Failure::new("Zlib error", -2, "Z_STREAM_ERROR"))?;
        let read = to_size(self.state.total_in() - before.0);
        let written = to_size(self.state.total_out() - before.1);
        if flush == FINISH && status != Status::StreamEnd && written < output.len() {
            return Err(Failure::truncated());
        }
        Ok((read, written))
    }

    fn reset(&mut self) -> Attempt<()> {
        *self = Self::new(self.format, self.level, self.window_bits, std::mem::take(&mut self.dictionary))?;
        Ok(())
    }

    fn set_level(&mut self, level: i32) {
        self.level = level;
        // The caller flushed the stream, so this cannot fail for lack of room.
        let _ = self.state.set_level(compression(level));
    }
}

pub(super) struct Inflater {
    format: Format,
    window_bits: u8,
    dictionary: Vec<u8>,
    /// Stop after the first member of a gzip file.
    one_member: bool,
    state: Decompress,
}

impl Inflater {
    pub(super) fn new(format: Format, window_bits: u8, dictionary: Vec<u8>, one_member: bool) -> Attempt<Self> {
        let state = Self::open(format, window_bits, &dictionary)?;
        Ok(Self { format, window_bits, dictionary, one_member, state })
    }

    fn open(format: Format, window_bits: u8, dictionary: &[u8]) -> Attempt<Decompress> {
        if format == Format::Gzip {
            return Ok(Decompress::new_gzip(window_bits));
        }
        let mut state = Decompress::new_with_window_bits(format != Format::Raw, window_bits);
        // Only raw data does not say that it needs a dictionary.
        if format == Format::Raw && !dictionary.is_empty() {
            state.set_dictionary(dictionary).map_err(|_| Failure::initialization())?;
        }
        Ok(state)
    }
}

impl Stream for Inflater {
    fn step(&mut self, flush: i32, input: &[u8], output: &mut [u8]) -> Step {
        if self.format == Format::Unknown {
            self.format = match input {
                [] if flush == FINISH => return Err(Failure::truncated()),
                [] => return Ok((0, 0)),
                [0x1f] | [0x1f, 0x8b, ..] => Format::Gzip,
                _ => Format::Zlib,
            };
            self.reset()?;
        }
        let mode = if flush == FINISH { FlushDecompress::Finish } else { FlushDecompress::Sync };
        let (mut read, mut written) = (0, 0);
        loop {
            let before = (self.state.total_in(), self.state.total_out());
            let result = self.state.decompress(&input[read..], &mut output[written..], mode);
            read += to_size(self.state.total_in() - before.0);
            written += to_size(self.state.total_out() - before.1);
            let status = match result {
                Ok(status) => status,
                Err(error) if error.needs_dictionary().is_some() => {
                    if self.dictionary.is_empty() {
                        return Err(Failure::new("Missing dictionary", 2, "Z_NEED_DICT"));
                    }
                    if self.state.set_dictionary(&self.dictionary).is_err() {
                        return Err(Failure::new("Bad dictionary", 2, "Z_NEED_DICT"));
                    }
                    continue;
                }
                Err(error) => return Err(Failure::new(error.message().unwrap_or("Zlib error"), -3, "Z_DATA_ERROR")),
            };
            // A gzip file can hold several members. Zeros after the last one
            // are padding.
            let another = self.format == Format::Gzip && !self.one_member;
            if status == Status::StreamEnd && another && input.get(read).is_some_and(|&byte| byte != 0) {
                self.reset()?;
                continue;
            }
            if status != Status::StreamEnd && flush == FINISH && written < output.len() {
                return Err(Failure::truncated());
            }
            return Ok((read, written));
        }
    }

    fn reset(&mut self) -> Attempt<()> {
        self.state = Self::open(self.format, self.window_bits, &self.dictionary)?;
        Ok(())
    }
}
