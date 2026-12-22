//! Where a change stream continues after it loses its connection or server cursor.

use mongodb::{
    bson::{raw::Result, RawArrayBuf, RawBsonRef, RawDocument, RawDocumentBuf, Timestamp},
    error::{Error as MongoError, ErrorKind, RESUMABLE_CHANGE_STREAM_ERROR},
};

const CURSOR_NOT_FOUND: i32 = 43;
// Servers before MongoDB 4.4 do not label these errors.
const RESUMABLE_CODES: &[i32] =
    &[6, 7, 63, 89, 91, 133, 150, 189, 234, 262, 9001, 10107, 11600, 11602, 13388, 13435, 13436, CURSOR_NOT_FOUND];

pub(super) fn is_resumable(error: &MongoError) -> bool {
    error.contains_label(RESUMABLE_CHANGE_STREAM_ERROR)
        || match error.kind.as_ref() {
            ErrorKind::Io(_) | ErrorKind::ConnectionPoolCleared { .. } => true,
            ErrorKind::Command(error) => RESUMABLE_CODES.contains(&error.code),
            _ => false,
        }
}

/// The position after the last batch. The shell reads a batch completely
/// before it asks for the next one.
#[derive(Default)]
pub(super) struct ResumePoint {
    token: Option<RawDocumentBuf>,
    opened_at: Option<Timestamp>,
    delivered: bool,
}

impl ResumePoint {
    pub(super) fn advance(&mut self, reply: &RawDocument) {
        if self.opened_at.is_none() {
            self.opened_at = reply.get_timestamp("operationTime").ok();
        }
        let Ok(cursor) = reply.get_document("cursor") else { return };
        let events = cursor.get_array("firstBatch").or_else(|_| cursor.get_array("nextBatch"));
        let last = events.ok().and_then(|events| events.into_iter().last()?.ok()?.as_document());
        self.delivered |= last.is_some();
        let token = cursor.get_document("postBatchResumeToken").ok();
        if let Some(token) = token.or_else(|| last?.get_document("_id").ok()) {
            self.token = Some(token.to_owned());
        }
    }

    /// Rewrite the `$changeStream` stage of the original command to continue here.
    pub(super) fn resume(&self, command: &RawDocument) -> Result<RawDocumentBuf> {
        let mut resumed = RawDocumentBuf::new();
        for field in command {
            match field? {
                ("pipeline", RawBsonRef::Array(stages)) => {
                    let mut pipeline = RawArrayBuf::new();
                    for stage in stages {
                        match stage? {
                            RawBsonRef::Document(stage) => match stage.get_document("$changeStream") {
                                Ok(options) => {
                                    let mut stage = RawDocumentBuf::new();
                                    stage.append("$changeStream", self.stage_options(options)?);
                                    pipeline.push(stage);
                                }
                                Err(_) => pipeline.push(stage.to_owned()),
                            },
                            other => pipeline.push(other.to_raw_bson()),
                        }
                    }
                    resumed.append("pipeline", pipeline);
                }
                (key, value) => resumed.append_ref(key, value),
            }
        }
        Ok(resumed)
    }

    fn stage_options(&self, original: &RawDocument) -> Result<RawDocumentBuf> {
        const POSITIONS: [&str; 3] = ["resumeAfter", "startAfter", "startAtOperationTime"];
        let has = |key| matches!(original.get(key), Ok(Some(_)));
        if self.token.is_none() && (self.opened_at.is_none() || POSITIONS.into_iter().any(has)) {
            return Ok(original.to_owned());
        }
        let mut options = RawDocumentBuf::new();
        for field in original {
            let (key, value) = field?;
            if !POSITIONS.contains(&key) {
                options.append_ref(key, value);
            }
        }
        match (&self.token, self.opened_at) {
            // Only startAfter can continue past the invalidate event it named.
            (Some(token), _) if has("startAfter") && !self.delivered => options.append("startAfter", token.clone()),
            (Some(token), _) => options.append("resumeAfter", token.clone()),
            (None, Some(time)) => options.append("startAtOperationTime", time),
            (None, None) => {}
        }
        Ok(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mongodb::bson::{doc, Document};

    fn resumed(replies: &[Document], stage: Document) -> Document {
        let mut point = ResumePoint::default();
        for reply in replies {
            point.advance(&RawDocumentBuf::try_from(reply).unwrap());
        }
        let command =
            doc! { "aggregate": "c", "pipeline": [{ "$changeStream": stage }, { "$match": {} }], "cursor": {} };
        let command = point.resume(&RawDocumentBuf::try_from(&command).unwrap()).unwrap();
        let command = Document::try_from(command).unwrap();
        assert_eq!(command.keys().collect::<Vec<_>>(), ["aggregate", "pipeline", "cursor"]);
        let pipeline = command.get_array("pipeline").unwrap();
        assert_eq!(pipeline[1].as_document(), Some(&doc! { "$match": {} }));
        pipeline[0].as_document().unwrap().get_document("$changeStream").unwrap().clone()
    }

    #[test]
    fn streams_resume_after_the_last_batch() {
        let opened = Timestamp { time: 7, increment: 1 };
        let empty = doc! { "cursor": { "firstBatch": [] }, "operationTime": opened };
        let event = doc! { "cursor": { "nextBatch": [{ "_id": { "t": 1 } }, { "_id": { "t": 2 } }] } };
        let post_batch = doc! { "cursor": { "nextBatch": [], "postBatchResumeToken": { "t": 3 } } };

        let started = resumed(std::slice::from_ref(&empty), doc! { "fullDocument": "default" });
        assert_eq!(started, doc! { "fullDocument": "default", "startAtOperationTime": opened });
        let explicit = doc! { "resumeAfter": { "t": 0 } };
        assert_eq!(resumed(std::slice::from_ref(&empty), explicit.clone()), explicit);
        assert_eq!(resumed(&[empty.clone(), event.clone()], explicit), doc! { "resumeAfter": { "t": 2 } });

        let after = doc! { "startAfter": { "t": 0 } };
        let idle = [empty, post_batch.clone()];
        assert_eq!(resumed(&idle, after.clone()), doc! { "startAfter": { "t": 3 } });
        assert_eq!(resumed(&[event, post_batch], after), doc! { "resumeAfter": { "t": 3 } });
    }
}
