//! Access to the bytes behind ArrayBuffers, typed arrays and DataViews.
//!
//! This is the only module of the Node.js layer that reads or writes memory
//! owned by the engine. Every function takes the pointer, uses it and drops
//! it without running JavaScript in between, because JavaScript could detach
//! or resize the buffer.

use std::{ops::Range, ptr::NonNull, slice};

use rquickjs::{qjs, ArrayBuffer, Ctx, Exception, Object, Result, TypedArray, Value};

use crate::js::number::to_usize;

#[derive(Clone, Copy)]
struct Region {
    data: NonNull<u8>,
    len: usize,
}

fn to_length(size: qjs::size_t) -> usize {
    usize::try_from(size).expect("a buffer in memory")
}

fn whole<'js>(buffer: &Object<'js>) -> Option<Region> {
    let object = buffer.as_value();
    let mut len = 0;
    // SAFETY: the value is alive. QuickJS returns null and leaves an exception
    // pending when the buffer is detached.
    let data = unsafe { qjs::JS_GetArrayBuffer(object.ctx().as_raw().as_ptr(), &mut len, object.as_raw()) };
    if data.is_null() {
        let _ = object.ctx().catch();
        return Some(Region { data: NonNull::dangling(), len: 0 });
    }
    NonNull::new(data).map(|data| Region { data, len: to_length(len) })
}

fn view_buffer<'js>(view: &Value<'js>) -> Option<(Value<'js>, usize, usize)> {
    let ctx = view.ctx();
    // SAFETY: the call only inspects the class of a live value.
    if unsafe { qjs::JS_GetTypedArrayType(view.as_raw()) } >= 0 {
        let (mut offset, mut len, mut element) = (0, 0, 0);
        // SAFETY: the view is alive, and the returned buffer or exception is owned here.
        let buffer = unsafe {
            let raw = ctx.as_raw().as_ptr();
            Value::from_raw(
                ctx.clone(),
                qjs::JS_GetTypedArrayBuffer(raw, view.as_raw(), &mut offset, &mut len, &mut element),
            )
        };
        if buffer.is_object() {
            return Some((buffer, to_length(offset), to_length(len)));
        }
        let _ = ctx.catch();
        return None;
    }
    // SAFETY: the call only inspects the class of a live value.
    if unsafe { qjs::JS_IsDataView(view.as_raw()) } {
        // Own properties could shadow these getters, so `region` checks the bounds.
        let object = view.as_object()?;
        let read = || -> Result<_> {
            Ok((object.get("buffer")?, object.get::<_, f64>("byteOffset")?, object.get::<_, f64>("byteLength")?))
        };
        return match read() {
            Ok((buffer, offset, len)) => Some((buffer, to_usize(offset), to_usize(len))),
            Err(_) => {
                let _ = ctx.catch();
                None
            }
        };
    }
    None
}

fn region(value: &Value<'_>) -> Option<Region> {
    if let Some((buffer, offset, len)) = view_buffer(value) {
        let all = is_buffer(&buffer).then(|| buffer.as_object().and_then(whole)).flatten()?;
        if offset.checked_add(len)? > all.len {
            // A resizable buffer shrank below the view, or it is detached.
            return Some(Region { data: NonNull::dangling(), len: 0 });
        }
        // SAFETY: the sum above keeps the pointer inside the buffer.
        return Some(Region { data: unsafe { all.data.add(offset) }, len });
    }
    is_buffer(value).then(|| value.as_object().and_then(whole)).flatten()
}

fn is_buffer(value: &Value<'_>) -> bool {
    value.as_object().is_some_and(|object| {
        object.is_array_buffer() || crate::js::class_name(object).as_deref() == Some("SharedArrayBuffer")
    })
}

fn required(value: &Value<'_>) -> Result<Region> {
    region(value).ok_or_else(|| Exception::throw_type(value.ctx(), "argument must be a buffer"))
}

pub(crate) fn is_bytes(value: &Value<'_>) -> bool {
    region(value).is_some()
}

/// Read the bytes of a buffer or view. `read` cannot reach a context, so it
/// cannot run JavaScript.
pub(crate) fn read<T>(value: &Value<'_>, read: impl FnOnce(&[u8]) -> T) -> Result<T> {
    let region = required(value)?;
    // SAFETY: nothing can detach or change the buffer while `read` runs.
    Ok(read(unsafe { slice::from_raw_parts(region.data.as_ptr(), region.len) }))
}

pub(crate) fn read_pair<T>(left: &Value<'_>, right: &Value<'_>, read: impl FnOnce(&[u8], &[u8]) -> T) -> Result<T> {
    let (left, right) = (required(left)?, required(right)?);
    // SAFETY: shared slices may overlap.
    Ok(unsafe {
        read(slice::from_raw_parts(left.data.as_ptr(), left.len), slice::from_raw_parts(right.data.as_ptr(), right.len))
    })
}

pub(crate) fn write<T>(value: &Value<'_>, write: impl FnOnce(&mut [u8]) -> T) -> Result<T> {
    let region = required(value)?;
    // SAFETY: nothing else can reach the buffer while `write` runs.
    Ok(write(unsafe { slice::from_raw_parts_mut(region.data.as_ptr(), region.len) }))
}

/// Read one buffer while writing to another. When they share memory, `run` gets
/// a copy of the input.
pub(crate) fn read_and_write<T>(
    input: &Value<'_>,
    output: &Value<'_>,
    run: impl FnOnce(&[u8], &mut [u8]) -> T,
) -> Result<T> {
    let (source, target) = (required(input)?, required(output)?);
    let (start, end) = (source.data.addr().get(), target.data.addr().get());
    let overlap = start < end + target.len && end < start + source.len;
    // SAFETY: each slice covers its own buffer, and the mutable one overlaps nothing
    // that `run` can reach.
    unsafe {
        let input = slice::from_raw_parts(source.data.as_ptr(), source.len);
        if overlap {
            let input = input.to_vec();
            return Ok(run(&input, slice::from_raw_parts_mut(target.data.as_ptr(), target.len)));
        }
        Ok(run(input, slice::from_raw_parts_mut(target.data.as_ptr(), target.len)))
    }
}

/// Write numbers to the start of a typed array, in the byte order of the system.
pub(crate) fn write_numbers<const N: usize>(
    value: &Value<'_>,
    numbers: impl IntoIterator<Item = [u8; N]>,
) -> Result<()> {
    write(value, |bytes| {
        for (target, number) in bytes.as_chunks_mut().0.iter_mut().zip(numbers) {
            *target = number;
        }
    })
}

/// The part of a buffer that an offset and a count cover.
pub(crate) fn range(length: usize, offset: usize, count: usize) -> Range<usize> {
    let start = offset.min(length);
    start..start.saturating_add(count).min(length)
}

/// Copy between two buffers that may share memory, and return the count.
pub(crate) fn copy(
    source: &Value<'_>,
    source_start: usize,
    target: &Value<'_>,
    target_start: usize,
    count: usize,
) -> Result<usize> {
    let (source, target) = (required(source)?, required(target)?);
    let count = count.min(source.len.saturating_sub(source_start)).min(target.len.saturating_sub(target_start));
    if count > 0 {
        // SAFETY: both ranges are inside their buffers, and `copy` allows overlap.
        unsafe {
            std::ptr::copy(source.data.as_ptr().add(source_start), target.data.as_ptr().add(target_start), count);
        }
    }
    Ok(count)
}

pub(crate) fn to_vec(value: &Value<'_>) -> Result<Vec<u8>> {
    read(value, <[u8]>::to_vec)
}

pub(crate) fn array<'js>(ctx: &Ctx<'js>, bytes: Vec<u8>) -> Result<TypedArray<'js, u8>> {
    TypedArray::from_arraybuffer(ArrayBuffer::new(ctx.clone(), bytes)?)
}
