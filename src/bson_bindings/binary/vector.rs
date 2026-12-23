//! BSON vector payload layout and JS typed-array adapters.

use rquickjs::{
    function::{Rest, This},
    Coerced, Constructor, Ctx, Exception, Function, Object, Result, TypedArray, Value,
};

use super::{argument, as_view, bson_error, buffer, bytes, call, constructor, content, nullish, subtype, VECTOR};
use crate::js::{
    number::{to_byte, to_u32},
    Builtin,
};

pub(super) const PACKED: u8 = 0x10;
pub(super) const FLOAT32: u8 = 0x27;
pub(super) const INT8: u8 = 0x03;
fn vector_payload(data: &Object<'_>, kind: u8) -> Result<Vec<u8>> {
    let payload = bytes(&content(data)?);
    if subtype(data)? != Some(VECTOR) {
        return Err(bson_error(data.ctx(), "Binary sub_type is not Vector"));
    }
    if payload.first().copied() != Some(kind) {
        let kind = match kind {
            INT8 => "Int8",
            FLOAT32 => "Float32",
            _ => "packed bit",
        };
        return Err(bson_error(data.ctx(), format!("Binary datatype field is not {kind}")));
    }
    let padding = payload.get(1).copied();
    let values = payload.get(2..).unwrap_or_default();
    if kind == PACKED {
        validate_packed_padding(data.ctx(), padding, values.is_empty())?;
    } else {
        if padding != Some(0) {
            return Err(bson_error(data.ctx(), "Invalid Vector: padding must be zero for int8 and float32 vectors"));
        }
        if kind == FLOAT32 && values.len() % size_of::<f32>() != 0 {
            return Err(bson_error(data.ctx(), "Invalid Vector: Float32 vector must contain a multiple of 4 bytes"));
        }
    }
    Ok(values.to_vec())
}

fn validate_packed_padding(ctx: &Ctx<'_>, padding: Option<u8>, empty: bool) -> Result<()> {
    if empty && padding != Some(0) {
        return Err(bson_error(ctx, "Invalid Vector: padding must be zero for packed bit vectors that are empty"));
    }
    if let Some(padding) = padding.filter(|&padding| padding > 7) {
        return Err(bson_error(
            ctx,
            format!("Invalid Vector: padding must be a value between 0 and 7. found: {padding}"),
        ));
    }
    Ok(())
}

pub(super) fn vector_array<'js>(binary: Object<'js>, kind: u8) -> Result<Value<'js>> {
    let ctx = binary.ctx();
    let data = TypedArray::new(ctx.clone(), vector_payload(&binary, kind)?)?;
    let ctor = match kind {
        INT8 => "Int8Array",
        FLOAT32 => "Float32Array",
        _ => return Ok(data.into_value()),
    };
    let data: Value = data.as_object().get("buffer")?;
    ctx.globals().get::<_, Constructor>(ctor)?.construct((data,))
}

pub(super) fn unpack_bits<'js>(This(binary): This<Object<'js>>) -> Result<TypedArray<'js, i8>> {
    let ctx = binary.ctx();
    let data: TypedArray<u8> = call(&binary, "toPackedBits", ())?;
    let buffer = buffer(&binary)?;
    let padding = buffer.get::<_, Coerced<i32>>(1)?.0;
    let padding = usize::try_from(padding).unwrap_or(0);
    let bits = data
        .len()
        .checked_mul(8)
        .and_then(|length| length.checked_sub(padding))
        .ok_or_else(|| Exception::throw_range(ctx, "invalid array length"))?;
    let data = bytes(&data);
    let values = (0..bits).map(|index| i8::from((data[index >> 3] >> (7 - (index & 7))) & 1 == 1)).collect::<Vec<_>>();
    TypedArray::new(ctx.clone(), values)
}

fn make_vector<'js>(ctx: &Ctx<'js>, kind: u8, padding: u8, data: Vec<u8>) -> Result<Object<'js>> {
    let mut vector = Vec::with_capacity(data.len() + 2);
    vector.extend([kind, padding]);
    vector.extend(data);
    constructor(ctx, "Binary")?.construct((TypedArray::new(ctx.clone(), vector)?, VECTOR))
}

pub(super) fn vector_from_array<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>, kind: u8) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    if nullish(&input) {
        return Err(crate::errors::nullish_property(&input, "byteLength"));
    }
    let input: Object = Builtin::Object.get::<Function>(&ctx)?.call((input,))?;
    let input = as_view(&ctx, &input)?;
    let padding = if kind == PACKED {
        let padding = to_byte(argument(&ctx, &args, 1).get::<Coerced<i32>>()?.0);
        validate_packed_padding(&ctx, Some(padding), input.is_empty())?;
        padding
    } else {
        0
    };
    make_vector(&ctx, kind, padding, bytes(&input))
}

pub(super) fn pack_bits<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<Object<'js>> {
    let input = argument(&ctx, &args, 0);
    if nullish(&input) {
        return Err(crate::errors::nullish_property(&input, "length"));
    }
    let bits: Object = Builtin::Object.get::<Function>(&ctx)?.call((input,))?;
    let length = to_u32(bits.get::<_, Coerced<f64>>("length")?.0);
    let mut packed = vec![0; (length as usize).div_ceil(8)];
    for index in 0..length {
        let bit: Value = bits.get(index)?;
        match bit.as_number() {
            Some(0.0) => {}
            Some(1.0) => packed[index as usize >> 3] |= 1 << (7 - (index & 7)),
            _ => {
                let value = bit.get::<Coerced<String>>()?.0;
                return Err(bson_error(&ctx, format!("Invalid bit value at {index}: must be 0 or 1, found {value}")));
            }
        }
    }
    let padding = u8::try_from(packed.len() * 8 - length as usize).expect("less than a byte is unused");
    make_vector(&ctx, PACKED, padding, packed)
}
