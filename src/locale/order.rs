//! The order in which the shell lists names.

use std::cmp::Ordering;

// Approximate the name ordering of Node's localeCompare using punctuation,
// digits and lowercase letters as primary weights.
fn collation_rank(ch: char) -> u32 {
    const PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    if let Some((_, rank)) = PUNCTUATION.chars().zip(0..).find(|(known, _)| *known == ch) {
        rank
    } else if ch.is_ascii_digit() {
        100 + ch as u32 - u32::from(b'0')
    } else {
        1000 + ch.to_lowercase().next().unwrap_or(ch) as u32
    }
}

pub(crate) fn locale_compare(left: &str, right: &str) -> Ordering {
    let order = left.chars().map(collation_rank).cmp(right.chars().map(collation_rank));
    order.then_with(|| {
        left.chars()
            .zip(right.chars())
            .find_map(|(a, b)| {
                (a != b)
                    .then(|| if a.to_lowercase().eq(std::iter::once(a)) { Ordering::Less } else { Ordering::Greater })
            })
            .unwrap_or(Ordering::Equal)
    })
}
