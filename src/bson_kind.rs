//! Canonical names shared by registration and the BSON conversion paths.

macro_rules! bson_kinds {
    ($($kind:ident),+ $(,)?) => {
        #[allow(clippy::upper_case_acronyms, reason = "the names are also the JavaScript BSON tags")]
        #[derive(Clone, Copy)]
        pub(crate) enum Kind { $($kind),+ }

        impl Kind {
            pub(crate) const ALL: &[Self] = &[$(Self::$kind),+];

            pub(crate) fn name(self) -> &'static str {
                match self { $(Self::$kind => stringify!($kind)),+ }
            }

            pub(crate) fn from_tag(tag: &str) -> Option<Self> {
                match tag {
                    $(stringify!($kind) => Some(Self::$kind),)+
                    "ObjectID" => Some(Self::ObjectId),
                    _ => None,
                }
            }
        }
    };
}

bson_kinds!(
    ObjectId, Long, Timestamp, Int32, Double, Decimal128, Binary, UUID, MinKey, MaxKey, BSONRegExp, BSONSymbol, Code,
    DBRef
);
