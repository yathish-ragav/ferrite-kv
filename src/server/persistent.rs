//! Persistent server lifecycle. Signals must already be registered when
//! entering this path. A cancelled parent still initiates an ordered drain.
use std::{future::Future, io, sync::Arc};

use tokio::sync::oneshot;
use tracing::info;

use super::{
    connection::{self, Database},
    listener,
};
use crate::{
    config::{PersistenceConfig, ServerConfig},
    error::FerriteError,
    persistence::{owner::Error, runtime::Queue},
};

struct Parent(Arc<Queue>);

impl Drop for Parent {
    fn drop(&mut self) {
        self.0.drain();
    }
}

fn failure(error: Error) -> FerriteError {
    match error {
        // ReplayError's Display limits context to the sequence and offset.
        Error::Replay(replay) => io::Error::other(format!("persistence error ({replay})")).into(),
        other => io::Error::other(other).into(),
    }
}

/// Run the executable's persistent service with a pre-registered signal.
/// Watchdog expiry terminates the process with status 1.
pub async fn run(
    config: ServerConfig,
    settings: PersistenceConfig,
    signal: impl Future<Output = &'static str>,
) -> Result<(), FerriteError> {
    config.validate()?;
    let queue = Queue::new().map_err(failure)?;
    let parent = Parent(queue.clone());
    let (ready, recover) = oneshot::channel();
    let owner_config = config.clone();
    let owner = tokio::task::spawn_blocking(move || queue.supervise(owner_config, settings, ready));

    let result = serve(config, &parent.0, recover, signal).await;
    drop(parent);
    owner
        .await
        .map_err(|_| failure(Error::Stopped))?
        .map_err(failure)?;
    result?;
    info!("FerriteKV shutdown complete");
    Ok(())
}

async fn serve(
    config: ServerConfig,
    queue: &Arc<Queue>,
    ready: oneshot::Receiver<()>,
    signal: impl Future<Output = &'static str>,
) -> Result<(), FerriteError> {
    tokio::pin!(signal);
    let mut shutdown = queue.shutdown();
    let bind = async {
        ready.await.map_err(|_| failure(Error::Stopped))?;
        listener::bind(&config).await
    };
    let socket = tokio::select! {
        biased;
        signal = &mut signal => {
            queue.drain();
            info!(signal, "FerriteKV shutdown initiated");
            return Ok(());
        }
        _ = shutdown.wait_for(|stop| *stop) => return Err(failure(Error::Stopped)),
        result = bind => result?,
    };

    let handler_config = config.clone();
    let handler_queue = queue.clone();
    let server = listener::run(socket, config, shutdown, move |stream, _| {
        let config = handler_config.clone();
        let queue = handler_queue.clone();
        async move {
            connection::handle(
                stream,
                &config,
                Database::Persistent(&queue),
                queue.shutdown(),
            )
            .await
        }
    });
    tokio::pin!(server);
    tokio::select! {
        biased;
        signal = &mut signal => {
            queue.drain();
            info!(signal, "FerriteKV shutdown initiated");
            server.await
        }
        result = &mut server => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::{Context, Waker};

    #[tokio::test]
    async fn signal_during_recovery_wins_over_simultaneous_readiness() {
        let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let config = ServerConfig {
            bind_addr: occupied.local_addr().unwrap(),
            ..ServerConfig::default()
        };
        let queue = Queue::new().unwrap();
        let (ready, recovery) = oneshot::channel();
        let (signal, stopping) = oneshot::channel();
        let mut service = Box::pin(serve(config, &queue, recovery, async {
            stopping.await.unwrap()
        }));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(service.as_mut().poll(&mut cx).is_pending());
        signal.send("test").unwrap();
        ready.send(()).unwrap();
        // A bind attempt here would fail with AddrInUse.
        assert!(matches!(
            service.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(()))
        ));
        assert!(*queue.shutdown().borrow());
    }

    #[test]
    fn parent_loss_signals_shutdown_without_owner_capacity() {
        let queue = Queue::new().unwrap();
        let parent = Parent(queue.clone());
        let shutdown = queue.shutdown();
        drop(parent);
        assert!(*shutdown.borrow());
    }
}
