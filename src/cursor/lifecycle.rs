//! What a shell cursor's driver cursor is doing, independent of buffered documents.

use crate::native::CursorId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Lifecycle {
    Unopened,
    Opening,
    Live(CursorId),
    Fetching(CursorId),
    Failed,
    Exhausted,
    Killed,
}

impl Lifecycle {
    pub(super) fn started(self) -> bool {
        !matches!(self, Self::Unopened)
    }

    pub(super) fn closed(self) -> bool {
        matches!(self, Self::Failed | Self::Exhausted | Self::Killed)
    }

    pub(super) fn killed(self) -> bool {
        matches!(self, Self::Killed)
    }

    pub(super) fn handle(self) -> Option<CursorId> {
        match self {
            Self::Live(handle) | Self::Fetching(handle) => Some(handle),
            _ => None,
        }
    }
}
