//! Descriptions of the methods that cursors inherit.

pub(super) type Descriptions = &'static [(&'static str, &'static str)];

/// The methods that read a cursor.
pub(super) const READING: Descriptions = &[
    ("close", "Closes the cursor and frees its server resources."),
    ("hasNext", "Returns true when another document is available."),
    ("isClosed", "Returns true once the server-side cursor is closed."),
    ("isExhausted", "Returns true when the cursor is closed and no buffered documents remain."),
    ("itcount", "Iterates the cursor and returns how many documents it yielded."),
    ("next", "Returns the next document, or null when the cursor is exhausted."),
    ("objsLeftInBatch", "Returns how many documents remain in the current batch."),
    ("toArray", "Returns all remaining documents as an array."),
    ("tryNext", "Returns the next document if one is ready."),
];

/// The methods for the results of a query or a pipeline.
pub(super) const RESULTS: Descriptions = &[
    ("batchSize", "Sets how many documents the server returns per batch, and how many the shell prints per iteration."),
    ("forEach", "Calls a function for each document. Returning false stops the iteration."),
    ("map", "Applies a function to each document as it is returned."),
    ("pretty", "Kept for compatibility. Results are always pretty-printed."),
];
