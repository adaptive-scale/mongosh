//! Regular expressions compiled on first use.

/// A pattern that is compiled once.
macro_rules! regex {
    ($pattern:literal) => {{
        static REGEX: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new($pattern).expect("valid pattern"));
        &*REGEX
    }};
}
pub(crate) use regex;
