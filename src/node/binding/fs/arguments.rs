//! The arguments of file system operations, read from JavaScript.

use std::path::PathBuf;

use rquickjs::{Coerced, Ctx, Result, Value};

use crate::{
    js::number::{to_i32, to_i64, to_u64, to_usize, wrap_u32},
    node::{bytes, encoding::Encoding},
};

/// Reads the arguments of one call from left to right.
pub(super) struct Arguments<'a, 'js> {
    ctx: &'a Ctx<'js>,
    values: std::slice::Iter<'a, Value<'js>>,
}

impl<'a, 'js> Arguments<'a, 'js> {
    pub(super) fn new(ctx: &'a Ctx<'js>, values: &'a [Value<'js>]) -> Self {
        Self { ctx, values: values.iter() }
    }

    pub(super) fn value(&mut self) -> Value<'js> {
        self.values.next().cloned().unwrap_or_else(|| Value::new_undefined(self.ctx.clone()))
    }

    pub(super) fn read<T: Argument>(&mut self) -> Result<T> {
        T::read(self)
    }
}

/// A type that an operation can take.
pub(super) trait Argument: Sized {
    /// How many JavaScript arguments it covers.
    const COUNT: usize = 1;

    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self>;
}

impl Argument for f64 {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        Ok(arguments.value().get::<Coerced<f64>>()?.0)
    }
}

macro_rules! numbers {
    ($($type:ty => $convert:ident;)+) => {$(
        impl Argument for $type {
            fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
                arguments.read().map($convert)
            }
        }
    )+};
}

numbers! {
    i32 => to_i32;
    u32 => wrap_u32;
    u64 => to_u64;
    usize => to_usize;
}

impl Argument for bool {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        Ok(arguments.value().as_bool().unwrap_or_default())
    }
}

impl Argument for Encoding {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        Ok(Self::from_name(Some(&arguments.value())))
    }
}

fn to_path(value: &Value<'_>) -> Result<PathBuf> {
    if let Some(text) = value.as_string() {
        return Ok(crate::js::text::display_text(text)?.into());
    }
    let bytes = bytes::to_vec(value)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_vec(bytes).into())
    }
    #[cfg(not(unix))]
    Ok(String::from_utf8_lossy(&bytes).into_owned().into())
}

impl Argument for PathBuf {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        to_path(&arguments.value())
    }
}

/// A file that is open already, or one to open.
pub(super) enum Source {
    Descriptor(i32),
    Path(PathBuf),
}

impl Argument for Source {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let value = arguments.value();
        Ok(match value.as_number() {
            Some(descriptor) => Self::Descriptor(to_i32(descriptor)),
            None => Self::Path(to_path(&value)?),
        })
    }
}

/// Where to read or write. Null, undefined and negative numbers mean the
/// current position of the file.
pub(super) struct Position(pub(super) Option<u64>);

impl Argument for Position {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let value = arguments.value();
        if crate::js::nullish(&value) {
            return Ok(Self(None));
        }
        let position = match value.as_big_int() {
            Some(position) => position.clone().to_i64()?,
            None => to_i64(value.get::<Coerced<f64>>()?.0),
        };
        Ok(Self(u64::try_from(position).ok()))
    }
}

/// Whether a missing file is an error, which it is by default.
pub(super) struct MustExist(pub(super) bool);

impl Argument for MustExist {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let value = arguments.value();
        Ok(Self(crate::js::nullish(&value) || value.as_bool().unwrap_or_default()))
    }
}

/// How many bytes fit in the part of a buffer given by an offset and a count.
pub(super) struct Room(pub(super) usize);

impl Argument for Room {
    const COUNT: usize = 3;

    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let (buffer, offset, count) = (arguments.value(), arguments.read()?, arguments.read()?);
        bytes::read(&buffer, |bytes| Self(bytes::range(bytes.len(), offset, count).len()))
    }
}

/// How many bytes fit in several buffers.
pub(super) struct Rooms(pub(super) usize);

impl Argument for Rooms {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let mut total = 0;
        for buffer in arguments.value().get::<Vec<Value>>()? {
            total += bytes::read(&buffer, <[u8]>::len)?;
        }
        Ok(Self(total))
    }
}

/// The part of a buffer given by an offset and a count.
pub(super) struct Part(pub(super) Vec<u8>);

impl Argument for Part {
    const COUNT: usize = 3;

    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let (buffer, offset, count) = (arguments.value(), arguments.read()?, arguments.read()?);
        bytes::read(&buffer, |bytes| Self(bytes[bytes::range(bytes.len(), offset, count)].to_vec()))
    }
}

/// The contents of several buffers.
pub(super) struct Parts(pub(super) Vec<u8>);

impl Argument for Parts {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let mut data = Vec::new();
        for buffer in arguments.value().get::<Vec<Value>>()? {
            bytes::read(&buffer, |bytes| data.extend_from_slice(bytes))?;
        }
        Ok(Self(data))
    }
}

/// Text or bytes to write to a whole file.
pub(super) struct Contents(pub(super) Vec<u8>);

impl Argument for Contents {
    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        Encoding::Utf8.bytes_of(&arguments.value()).map(Self)
    }
}

/// Text to write, followed by its position and its encoding.
pub(super) struct Text {
    pub(super) data: Vec<u8>,
    pub(super) position: Option<u64>,
}

impl Argument for Text {
    const COUNT: usize = 3;

    fn read(arguments: &mut Arguments<'_, '_>) -> Result<Self> {
        let (text, Position(position), encoding) =
            (arguments.value(), arguments.read()?, arguments.read::<Encoding>()?);
        Ok(Self { data: encoding.bytes_of(&text)?, position })
    }
}
