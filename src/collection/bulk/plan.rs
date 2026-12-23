//! Batch layout and BSON size accounting for collection bulk operations.

use rquickjs::{Ctx, Exception, Result};

use super::{Kind, Operation};
use crate::{
    convert::{array_entry_size, Conv},
    errors,
    js::number::to_index,
    write_batch,
};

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
        let index = self.ops.len();
        self.kind == kind && write_batch::fits(index, self.bytes, array_entry_size(index, bytes), MAX_BATCH_BYTES)
    }

    fn push(&mut self, operation: &'a Operation<'js>, bytes: usize) {
        self.bytes += array_entry_size(self.ops.len(), bytes);
        self.ops.push(operation);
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
        Ok(to_index(self.ops[0].index + index))
    }
}

pub(super) fn build_batches<'a, 'js>(ops: &'a [Operation<'js>], ordered: bool) -> Result<Vec<Batch<'a, 'js>>> {
    let Some(first) = ops.first() else { return Ok(Vec::new()) };
    let sizing = Conv::new(first.payload.ctx())?;
    let mut batches: Vec<Batch<'a, 'js>> = Vec::new();
    let mut open: [Option<Batch<'a, 'js>>; 3] = Default::default();
    for op in ops {
        // Validate every operation before sending any batch. The sizing visit
        // is separate from execution, as in the Node driver.
        let size = sizing.measure_bulk_document(&op.payload)?;
        if size >= write_batch::MAX_BSON_BYTES {
            return Err(errors::argument(
                op.payload.ctx(),
                format!("Document is larger than the maximum size {}", write_batch::MAX_BSON_BYTES),
            ));
        }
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
        batch.push(op, size);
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
