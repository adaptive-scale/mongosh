//! The error classes and codes that scripts can observe.

use super::Fields;

/// Declares every class once: its JavaScript name, base class and extra fields.
macro_rules! error_classes {
    ($($name:ident($base:ident, $fields:ident);)+) => {
        /// An error class of mongosh or the Node.js driver, spelled as in JavaScript.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum ErrorClass {
            $($name,)+
        }

        impl ErrorClass {
            pub(crate) const fn name(self) -> &'static str {
                match self {
                    $(Self::$name => stringify!($name),)+
                }
            }
        }

        /// Classes with the name of their base, which precedes them.
        pub(super) const CLASSES: &[(ErrorClass, &str, Fields)] =
            &[$((ErrorClass::$name, stringify!($base), Fields::$fields),)+];
    };
}

error_classes! {
    MongoshBaseError(Error, Shell);
    MongoshInvalidInputError(MongoshBaseError, Shell);
    MongoshRuntimeError(MongoshBaseError, Shell);
    MongoshInternalError(MongoshBaseError, Shell);
    MongoshUnimplementedError(MongoshBaseError, Shell);
    MongoshDeprecatedError(MongoshBaseError, Shell);
    MongoshCommandFailed(MongoshBaseError, Shell);
    MongoshWarning(MongoshBaseError, Shell);
    MongoshInterruptedError(Error, Plain);
    MongoDBOIDCError(Error, Plain);
    MongoError(Error, Driver);
    MongoDriverError(MongoError, Driver);
    MongoAPIError(MongoDriverError, Driver);
    MongoRuntimeError(MongoDriverError, Driver);
    MongoInvalidArgumentError(MongoAPIError, Driver);
    MongoCursorExhaustedError(MongoAPIError, Driver);
    MongoClientClosedError(MongoAPIError, Driver);
    MongoCursorInUseError(MongoAPIError, Driver);
    MongoBatchReExecutionError(MongoAPIError, Driver);
    MongoNotConnectedError(MongoAPIError, Driver);
    MongoExpiredSessionError(MongoAPIError, Driver);
    MongoCompatibilityError(MongoAPIError, Driver);
    MongoTransactionError(MongoAPIError, Driver);
    MongoTailableCursorError(MongoAPIError, Driver);
    MongoParseError(MongoDriverError, Driver);
    MongoNetworkError(MongoError, Driver);
    MongoNetworkTimeoutError(MongoNetworkError, Driver);
    MongoServerSelectionError(MongoError, Driver);
    MongoOperationTimeoutError(MongoDriverError, Driver);
    MongoServerError(MongoError, Server);
    MongoWriteConcernError(MongoServerError, Server);
    MongoBulkWriteError(MongoServerError, BulkWrite);
    MongoClientBulkWriteError(MongoServerError, Server);
    MongoClientBulkWriteExecutionError(MongoRuntimeError, Driver);
    MongoCryptError(MongoError, Driver);
    MongoCryptInvalidArgumentError(MongoCryptError, Driver);
    MongoCryptCreateDataKeyError(MongoCryptError, Driver);
    MongoCryptCreateEncryptedCollectionError(MongoCryptError, Driver);
}

/// The `code` of a mongosh error, which also appears in its message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErrorCode {
    InvalidArgument,
    InvalidOperation,
    Deprecated,
    CommandFailed,
    NotImplemented,
    NotSharded,
    NoReplicaSet,
    NotMongos,
    NotConnected,
    NotUsingEncryption,
}

impl ErrorCode {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "COMMON-10001",
            Self::InvalidOperation => "COMMON-10002",
            Self::Deprecated => "COMMON-10003",
            Self::CommandFailed => "COMMON-10004",
            Self::NotImplemented => "COMMON-90002",
            Self::NotSharded => "SHAPI-10001",
            Self::NoReplicaSet => "SHAPI-10002",
            Self::NotMongos => "SHAPI-10003",
            Self::NotConnected => "SHAPI-10004",
            Self::NotUsingEncryption => "SHAPI-10005",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CLASSES;

    #[test]
    fn bases_are_declared_before_their_subclasses() {
        for (index, (class, base, _)) in CLASSES.iter().enumerate() {
            let declared = CLASSES[..index].iter().any(|(earlier, ..)| earlier.name() == *base);
            assert!(*base == "Error" || declared, "{} precedes its base {base}", class.name());
        }
    }
}
