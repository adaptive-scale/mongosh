//! Shared descriptions for cursor methods and inherited methods.

pub(super) const BATCH_SIZE: &str =
    "Sets how many documents the server returns per batch, and how many the shell prints per iteration.";
pub(super) const CLOSE: &str = "Closes the cursor and frees its server resources.";
pub(super) const FOR_EACH: &str = "Calls a function for each document. Returning false stops the iteration.";
pub(super) const IS_CLOSED: &str = "Returns true once the server-side cursor is closed.";
pub(super) const IS_EXHAUSTED: &str = "Returns true when the cursor is closed and no buffered documents remain.";
pub(super) const ITCOUNT: &str = "Iterates the cursor and returns how many documents it yielded.";
pub(super) const MAP: &str = "Applies a function to each document as it is returned.";
pub(super) const NEXT: &str = "Returns the next document, or null when the cursor is exhausted.";
pub(super) const OBJS_LEFT_IN_BATCH: &str = "Returns how many documents remain in the current batch.";
pub(super) const PRETTY: &str = "Kept for compatibility. Results are always pretty-printed.";
pub(super) const TO_ARRAY: &str = "Returns all remaining documents as an array.";
pub(super) const HAS_NEXT: &str = "Returns true when another document is available.";
pub(super) const TRY_NEXT: &str = "Returns the next document if one is ready.";
