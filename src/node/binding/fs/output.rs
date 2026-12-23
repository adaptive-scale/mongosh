//! The results of file system operations, turned into JavaScript values.

use std::ffi::OsString;

use rquickjs::{Array, Ctx, IntoJs, Result, TypedArray, Value};

use super::arguments::Arguments;
use crate::node::{bytes, encoding::Encoding};

pub(super) enum Output {
    Nothing,
    Flag(bool),
    Number(f64),
    Name(OsString, Encoding),
    Text(String),
    /// Bytes for the buffers that the caller passed.
    Read(Vec<u8>),
    /// Numbers that become a typed array, of BigInts if the flag is set.
    Numbers(Box<[i64]>, bool),
    /// The names in a directory, with their types if the caller wants these.
    Names(Vec<OsString>, Option<Vec<i32>>, Encoding),
}

impl From<()> for Output {
    fn from((): ()) -> Self {
        Self::Nothing
    }
}

impl From<bool> for Output {
    fn from(flag: bool) -> Self {
        Self::Flag(flag)
    }
}

impl From<i32> for Output {
    fn from(number: i32) -> Self {
        Self::Number(number.into())
    }
}

impl From<usize> for Output {
    fn from(count: usize) -> Self {
        Self::Number(count as f64)
    }
}

impl Output {
    /// `arguments` are those of the call. A read fills the buffers among them.
    pub(super) fn into_value<'js>(self, ctx: &Ctx<'js>, arguments: &[Value<'js>]) -> Result<Value<'js>> {
        match self {
            Self::Nothing => Ok(Value::new_undefined(ctx.clone())),
            Self::Flag(flag) => flag.into_js(ctx),
            Self::Number(number) => number.into_js(ctx),
            Self::Name(name, encoding) => encoding.to_value(ctx, name.into_encoded_bytes()),
            Self::Text(text) => text.into_js(ctx),
            Self::Read(data) => {
                fill(Arguments::new(ctx, arguments), &data)?;
                (data.len() as f64).into_js(ctx)
            }
            Self::Numbers(numbers, true) => TypedArray::<i64>::new(ctx.clone(), numbers)?.into_js(ctx),
            Self::Numbers(numbers, false) => {
                let numbers: Vec<_> = numbers.iter().map(|&number| number as f64).collect();
                TypedArray::<f64>::new(ctx.clone(), numbers)?.into_js(ctx)
            }
            Self::Names(names, types, encoding) => {
                let output = Array::new(ctx.clone())?;
                for (index, name) in names.into_iter().enumerate() {
                    output.set(index, encoding.to_value(ctx, name.into_encoded_bytes())?)?;
                }
                match types {
                    Some(types) => vec![output.into_value(), types.into_js(ctx)?].into_js(ctx),
                    None => output.into_js(ctx),
                }
            }
        }
    }
}

/// Copy what was read to the second argument: one buffer with an offset, or a
/// list of buffers.
fn fill(mut arguments: Arguments<'_, '_>, mut data: &[u8]) -> Result<()> {
    arguments.value();
    let target = arguments.value();
    if !target.is_array() {
        let offset = arguments.read()?;
        return bytes::write(&target, |target| {
            copy_into(target, offset, data);
        });
    }
    for buffer in target.get::<Vec<Value>>()? {
        let count = bytes::write(&buffer, |target| copy_into(target, 0, data))?;
        data = &data[count..];
    }
    Ok(())
}

/// Copy as much as fits. A script can shrink a buffer while a read is running.
fn copy_into(target: &mut [u8], offset: usize, data: &[u8]) -> usize {
    let target = target.get_mut(offset..).unwrap_or_default();
    let count = data.len().min(target.len());
    target[..count].copy_from_slice(&data[..count]);
    count
}
