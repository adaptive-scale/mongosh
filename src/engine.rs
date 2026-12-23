//! The QuickJS runtime and the shell bindings installed in it.

#[cfg(test)]
use crate::classes::ShellClass;
use rquickjs::{qjs, CatchResultExt, Context, Ctx, Runtime};

use crate::{
    bson_bindings, cursor, database, ejson, errors, help, mongo, replica_set, scheduler, session, sharding, shell,
    snippets, streams,
};

// Leave space for the interpreter to unwind and for Rust bindings that
// re-enter JavaScript on the same thread.
const JS_STACK_SIZE: usize = if cfg!(test) { 512 * 1024 } else { 24 * 1024 * 1024 };

pub(crate) struct Engine {
    // Field order matters: the context must be dropped before its runtime.
    context: Context,
    _runtime: Runtime,
}

impl Engine {
    pub(crate) fn new() -> Result<Engine, String> {
        let runtime = Runtime::new().map_err(|e| e.to_string())?;
        runtime.set_interrupt_handler(Some(Box::new(crate::runtime::interrupt_requested)));
        runtime.set_host_promise_rejection_tracker(Some(Box::new(scheduler::track_rejection)));
        runtime.set_loader(crate::node::Modules, crate::node::Modules);
        let context = Context::full(&runtime).map_err(|e| e.to_string())?;

        context.with(|ctx| -> Result<(), String> {
            // SAFETY: rquickjs disables its stack check for limits above 16 MiB. The
            // shell owns this thread's 64 MiB stack, so it can safely give
            // QuickJS enough room to parse deeply nested JSON as well.
            unsafe {
                qjs::JS_SetMaxStackSize(qjs::JS_GetRuntime(ctx.as_raw().as_ptr()), JS_STACK_SIZE as _);
            }
            // Bindings that depend on other classes or intrinsics are installed
            // after their dependencies.
            type Register = for<'js> fn(&Ctx<'js>) -> rquickjs::Result<()>;
            let bindings: &[(&str, Register)] = &[
                ("builtins", crate::builtins::register),
                ("warnings", crate::warnings::register),
                ("classes", crate::classes::register),
                ("connection state", crate::active::register),
                ("settings", crate::settings::register_state),
                ("locale formatting", crate::locale::register),
                ("value formatting", crate::inspect::register),
                ("BSON", bson_bindings::register),
                ("BSON size", crate::convert::register),
                ("errors", errors::register),
                ("error display", crate::diagnostics::register),
                ("source locations", crate::source::register),
                ("help", help::register),
                ("BSON help", bson_bindings::register_help),
                ("EJSON", ejson::register),
                ("sessions", session::register),
                ("Mongo", mongo::register),
                ("encryption", crate::encryption::register),
                ("cursors", cursor::register),
                ("collections", crate::collection::register),
                ("Database", database::register),
                ("replica set helpers", replica_set::register),
                ("sharding helpers", sharding::register),
                ("stream processing", streams::register),
                ("snippets", snippets::register),
                ("shell commands", shell::register),
                ("job queue", scheduler::register),
                ("timers", scheduler::timers::register),
                ("runtime globals", crate::runtime_globals::register),
                ("Node.js modules", crate::node::register),
            ];
            for (name, register) in bindings {
                register(&ctx).catch(&ctx).map_err(|e| format!("failed to initialize {name}: {e}"))?;
            }
            Ok(())
        })?;

        Ok(Engine { context, _runtime: runtime })
    }

    pub(crate) fn context(&self) -> &Context {
        &self.context
    }

    #[cfg(test)]
    pub(crate) fn collect_garbage(&self) {
        self._runtime.run_gc();
    }

    /// Give a test's scripts an `internals` global with the shell's own classes.
    #[cfg(test)]
    pub(crate) fn expose_internals(&self) {
        self.context
            .with(|ctx| {
                let internals = crate::js::object!(ctx; "bson" => bson_bindings::library(&ctx), "inspect" => crate::inspect::function(&ctx));
                for class in
                    [ShellClass::Collection, ShellClass::ReplicaSet, ShellClass::Session]
                {
                    internals.set(class.name(), class.constructor(&ctx))?;
                }
                ctx.globals().set("internals", internals)
            })
            .unwrap();
    }
}
