//! Batch layout and BSON size accounting for collection bulk operations.

use super::{Kind, Operation};
use crate::{convert::Conv, js::object, write_batch};
use rquickjs::{Ctx, Exception, Result};

// Leave room for the command envelope in the server's BSON document limit.
const MAX_BATCH_BYTES: usize = write_batch::MAX_BSON_BYTES - 16 * 1024;

pub(super) struct Batch<'a, 'js> {
    pub(super) kind: Kind,
    pub(super) ops: Vec<&'a Operation<'js>>,
    pub(super) bytes: usize,
}

impl<'a, 'js> Batch<'a, 'js> {
    fn new(kind: Kind) -> Self {
        Self { kind, ops: Vec::new(), bytes: 0 }
    }

    fn can_fit(&self, kind: Kind, bytes: usize) -> bool {
        self.kind == kind && write_batch::fits(self.ops.len(), self.bytes, bytes, MAX_BATCH_BYTES)
    }
    pub(super) fn operation(&self, index: usize, ctx: &Ctx<'_>) -> Result<&'a Operation<'js>> {
        self.ops
            .get(index)
            .copied()
            .ok_or_else(|| Exception::throw_type(ctx, "cannot read property 'index' of undefined"))
    }

    pub(super) fn upsert_key(&self, index: usize, ctx: &Ctx<'_>) -> Result<u32> {
        self.operation(index, ctx)?;
        // mongosh offsets the batch-local index by the first operation's
        // original position, even when unordered writes group by command.
        Ok((self.ops[0].index + index) as u32)
    }
}

pub(super) fn build_batches<'a, 'js>(ops: &'a [Operation<'js>], ordered: bool) -> Result<Vec<Batch<'a, 'js>>> {
    let mut batches: Vec<Batch<'a, 'js>> = Vec::new();
    let mut open: [Option<Batch<'a, 'js>>; 3] = Default::default();
    let sizing = match ops {
        [first, _, ..] => Some(Conv::new(first.payload.ctx())?),
        _ => None,
    };
    for op in ops {
        // Keep the sizing visit separate from execution. Hooks and getters can
        // supply a different document when the command is sent.
        let size = if let Some(sizing) = &sizing {
            let payload = if op.kind == Kind::Insert {
                op.payload.clone()
            } else {
                object!(op.payload.ctx(); "d" => op.payload.clone()).into_value()
            };
            sizing.measure_bulk_document(&payload)?
        } else {
            0
        };
        let batch = if ordered {
            if !batches.last().is_some_and(|batch| batch.can_fit(op.kind, size)) {
                batches.push(Batch::new(op.kind));
            }
            batches.last_mut().expect("a batch was selected")
        } else {
            let slot = &mut open[op.kind.index()];
            if slot.as_ref().is_some_and(|batch| !batch.can_fit(op.kind, size)) {
                batches.extend(slot.take());
            }
            slot.get_or_insert_with(|| Batch::new(op.kind))
        };
        batch.ops.push(op);
        batch.bytes += size;
    }
    // Full batches have already been queued. Flush the remaining unordered
    // batches in insert, update, delete order.
    batches.extend(open.into_iter().flatten());
    Ok(batches)
}

pub(super) fn remaining<'b, 'a, 'js>(batches: &'b [Batch<'a, 'js>], ordered: bool) -> Vec<&'b Batch<'a, 'js>> {
    if ordered {
        return batches.last().into_iter().collect();
    }
    [Kind::Insert, Kind::Update, Kind::Delete]
        .into_iter()
        .filter_map(|kind| batches.iter().rfind(|batch| batch.kind == kind))
        .collect()
}
