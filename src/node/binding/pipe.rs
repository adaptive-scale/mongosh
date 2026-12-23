//! Pipes to the standard streams of a child.

use std::{io, sync::Arc};

use rquickjs::{Class, Ctx, Function, IntoJs, Result, Value};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::ChildStdin,
    sync::{watch, Mutex},
};

use super::plain_class;
use crate::{
    node::{bytes, errno},
    runtime,
    scheduler::pending,
};

/// How much to read from a pipe at once.
pub(super) const CHUNK: usize = 64 * 1024;

pub(super) enum End {
    Read(Box<dyn AsyncRead + Send + Unpin>),
    Write(ChildStdin),
}

/// Our end of a pipe to a child, or the input of a terminal.
pub(super) struct ChildPipe {
    end: Arc<Mutex<Option<End>>>,
    closed: watch::Sender<bool>,
}
plain_class!(ChildPipe, Readable);

impl ChildPipe {
    pub(super) fn create<'js>(ctx: &Ctx<'js>, end: Option<End>) -> Result<Value<'js>> {
        let Some(end) = end else { return Ok(Value::new_null(ctx.clone())) };
        let pipe = Self { end: Arc::new(Mutex::new(Some(end))), closed: watch::Sender::new(false) };
        Class::instance(ctx.clone(), pipe)?.into_js(ctx)
    }

    /// Run one transfer in the background until it ends or the pipe closes,
    /// and then call `callback(status, bytes)`. Returns the id of the operation.
    pub(super) fn transfer<'js>(&self, ctx: &Ctx<'js>, callback: Function<'js>, data: Option<Vec<u8>>) -> u64 {
        let completion = pending::begin(ctx, callback, Vec::new());
        let id = completion.id();
        let end = self.end.clone();
        let mut closed = self.closed.subscribe();
        runtime::shared().spawn(async move {
            let work = async {
                match (end.lock().await.as_mut(), data) {
                    (Some(End::Read(source)), None) => {
                        let mut chunk = vec![0; CHUNK];
                        let count = source.read(&mut chunk).await?;
                        chunk.truncate(count);
                        Ok(chunk)
                    }
                    (Some(End::Write(target)), Some(data)) => {
                        target.write_all(&data).await?;
                        target.flush().await.map(|()| Vec::new())
                    }
                    _ => Err(io::Error::from(io::ErrorKind::BrokenPipe)),
                }
            };
            let outcome = tokio::select! {
                biased;
                _ = closed.wait_for(|closed| *closed) => Err(errno::number("ECANCELED")),
                outcome = work => outcome.map_err(|error| errno::of(&error)),
            };
            completion.finish(pending::finish(move |ctx, _| {
                Ok(match outcome {
                    Ok(chunk) => vec![0.into_js(ctx)?, bytes::array(ctx, chunk)?.into_value()],
                    Err(code) => vec![code.into_js(ctx)?],
                })
            }));
        });
        id
    }

    pub(super) fn close(&self) {
        self.closed.send_replace(true);
        let end = self.end.clone();
        // A transfer that is stopping may still hold the pipe for a moment.
        runtime::shared().spawn(async move { *end.lock().await = None });
    }
}
