//! JavaScript numbers and Rust integers.

/// Drop the fraction and limit the number to the range of the type. NaN becomes 0.
macro_rules! limited {
    ($($name:ident => $integer:ty;)+) => {
        $(
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "this is where it is intended")]
            pub(crate) fn $name(number: f64) -> $integer {
                number as $integer
            }
        )+
    };
}

limited! {
    to_i32 => i32;
    to_i64 => i64;
    to_u32 => u32;
    to_u64 => u64;
    to_usize => usize;
}

/// Convert a number like JavaScript does for unsigned 32-bit integers, but
/// limit it to the range of the type. Negative numbers count from the end.
pub(crate) fn wrap_u32(number: f64) -> u32 {
    if number < 0.0 {
        to_i32(number).cast_unsigned()
    } else {
        to_u32(number)
    }
}

/// The lowest byte of an integer, as typed arrays store it.
pub(crate) fn to_byte(integer: i32) -> u8 {
    integer.to_le_bytes()[0]
}

/// A position in a JavaScript array, whose length always fits in 32 bits.
pub(crate) fn to_index(index: usize) -> u32 {
    u32::try_from(index).expect("JavaScript arrays have 32-bit lengths")
}
