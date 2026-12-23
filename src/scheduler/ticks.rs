//! Callbacks queued with `process.nextTick()`.

use std::{cell::RefCell, collections::VecDeque};

use rquickjs::{function::Rest, Ctx, Function, Result, Value};

use crate::js::{continuation, install, js_state, state};

/// A callback, its arguments and its continuation data.
type Tick<'js> = (Function<'js>, Vec<Value<'js>>, Value<'js>);

#[derive(Default)]
struct NextTicks<'js>(RefCell<VecDeque<Tick<'js>>>);

js_state!(NextTicks);

pub(super) fn register(ctx: &Ctx<'_>) -> Result<()> {
    install(ctx, NextTicks::default())
}

pub(crate) fn next_tick<'js>(ctx: Ctx<'js>, Rest(args): Rest<Value<'js>>) -> Result<()> {
    let callback = super::timers::callback(&ctx, crate::js::argument(&ctx, &args, 0))?;
    let args = args.into_iter().skip(1).collect();
    state::<NextTicks>(&ctx).0.borrow_mut().push_back((callback, args, continuation::get(&ctx)));
    Ok(())
}

pub(super) fn has_next_ticks(ctx: &Ctx<'_>) -> bool {
    !state::<NextTicks>(ctx).0.borrow().is_empty()
}

pub(super) fn run_next_ticks(ctx: &Ctx<'_>) -> Result<bool> {
    let mut ran = false;
    while has_next_ticks(ctx) {
        // An exception drops the other callbacks of the same round.
        let round = state::<NextTicks>(ctx).0.take();
        for (callback, args, data) in round {
            continuation::run_with(ctx, &data, || callback.call::<_, Value>((Rest(args),)))?;
        }
        ran = true;
    }
    Ok(ran)
}
