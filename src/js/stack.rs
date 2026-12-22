//! Native stack budget shared by re-entrant JavaScript traversal helpers.

use std::{cell::Cell, marker::PhantomData, rc::Rc};

use rquickjs::{Ctx, Exception, Result};

// Test threads have smaller stacks than the shell thread.
const STACK_BUDGET: usize = if cfg!(test) { 512 * 1024 } else { 8 * 1024 * 1024 };

thread_local! {
    static ORIGIN: Cell<Option<usize>> = const { Cell::new(None) };
}

fn position(marker: &u8) -> usize {
    std::hint::black_box(marker) as *const u8 as usize
}

pub(crate) struct StackBudget<'frame> {
    previous: Option<usize>,
    frame: PhantomData<(&'frame u8, Rc<()>)>,
}

impl<'frame> StackBudget<'frame> {
    // Keep the marker in the caller's frame for the lifetime of the guard.
    pub(crate) fn enter(marker: &'frame u8) -> Self {
        let previous = ORIGIN.get();
        ORIGIN.set(Some(previous.unwrap_or_else(|| position(marker))));
        Self { previous, frame: PhantomData }
    }

    pub(crate) fn exceeded() -> bool {
        let marker = 0;
        ORIGIN.get().is_some_and(|start| start.abs_diff(position(&marker)) > STACK_BUDGET)
    }

    pub(crate) fn check(ctx: &Ctx<'_>) -> Result<()> {
        if Self::exceeded() {
            return Err(Exception::throw_range(ctx, "Maximum call stack size exceeded"));
        }
        Ok(())
    }
}

impl Drop for StackBudget<'_> {
    fn drop(&mut self) {
        ORIGIN.set(self.previous);
    }
}
