use std::cell::Cell;
use std::future::{pending, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

use tokio::sync::oneshot;

use super::*;

// No executor advances these futures between polls. A tick is consumed
// only when the delay is polled, so a simultaneous stop can be distinguished
// from a stop detected by the second check after the delay.
fn poll<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

#[derive(Default)]
struct Ticks {
    ready: Cell<bool>,
    delays: Cell<usize>,
    cycles: Cell<usize>,
}

impl Ticks {
    fn driver(&self, rx: watch::Receiver<bool>) -> impl Future<Output = ()> + '_ {
        periodic(
            rx,
            |duration| {
                assert_eq!(duration, Duration::from_millis(10));
                assert_eq!(self.delays.get(), self.cycles.get());
                self.delays.set(self.delays.get() + 1);
                poll_fn(|_| {
                    if self.ready.replace(false) {
                        Poll::Ready(())
                    } else {
                        Poll::Pending
                    }
                })
            },
            || {
                assert_eq!(self.delays.get(), self.cycles.get() + 1);
                self.cycles.set(self.cycles.get() + 1);
            },
        )
    }
}

#[test]
fn watch_stop_or_closure_wins_before_first_cycle_and_during_delay() {
    for close in [false, true] {
        for start in [false, true] {
            for tick in [false, true] {
                let ticks = Ticks::default();
                let (tx, rx) = watch::channel(false);
                let mut driver = Box::pin(ticks.driver(rx));
                if start {
                    assert!(poll(driver.as_mut()).is_pending());
                    assert_eq!(ticks.delays.get(), 1);
                }
                ticks.ready.set(tick);
                if close {
                    drop(tx);
                } else {
                    tx.send_replace(true);
                }
                assert!(poll(driver.as_mut()).is_ready());
                assert_eq!(ticks.ready.get(), tick);
                assert_eq!(ticks.cycles.get(), 0);
            }
        }
    }
}

#[test]
fn stop_arriving_in_delay_poll_prevents_work() {
    let (tx, rx) = watch::channel(false);
    let mut driver = Box::pin(periodic(
        rx,
        |_| async {
            tx.send_replace(true);
        },
        || panic!("cycle after stop"),
    ));
    assert!(poll(driver.as_mut()).is_ready());
}

#[test]
fn each_completed_cycle_starts_a_fresh_delay_and_stop_ends_it() {
    let ticks = Ticks::default();
    let (tx, rx) = watch::channel(false);
    let mut driver = Box::pin(ticks.driver(rx));
    assert!(poll(driver.as_mut()).is_pending());
    assert_eq!(ticks.cycles.get(), 0);
    for completed in 1..=3 {
        ticks.ready.set(true);
        assert!(poll(driver.as_mut()).is_pending());
        assert!(poll(driver.as_mut()).is_pending());
        assert_eq!(ticks.cycles.get(), completed);
        assert_eq!(ticks.delays.get(), completed + 1);
    }
    tx.send_replace(true);
    ticks.ready.set(true);
    assert!(poll(driver.as_mut()).is_ready());
    assert_eq!(ticks.cycles.get(), 3);
    assert!(ticks.ready.get());
}

#[test]
fn signal_wins_ready_tick_and_drops_driver_before_listener_drain() {
    let ticks = Ticks::default();
    let (tx, rx) = watch::channel(false);
    let mut listener_stop = rx.clone();
    let (signal, signalled) = oneshot::channel();
    let (finish, drained) = oneshot::channel();
    let store = Arc::new(Store::new(Default::default()).unwrap());
    let weak = Arc::downgrade(&store);
    let driver = ticks.driver(rx);
    let maintenance = async move {
        driver.await;
        drop(store);
    };
    let listener = async {
        listener_stop.wait_for(|stop| *stop).await.unwrap();
        assert!(weak.upgrade().is_none());
        drained.await.unwrap();
        Ok(())
    };
    let mut parent = Box::pin(supervise(
        async { signalled.await.unwrap() },
        listener,
        maintenance,
        tx,
    ));
    assert!(poll(parent.as_mut()).is_pending());
    assert!(weak.upgrade().is_some());
    ticks.ready.set(true);
    assert!(poll(parent.as_mut()).is_pending());
    assert_eq!(ticks.cycles.get(), 1);
    ticks.ready.set(true);
    signal.send("test").unwrap();
    assert!(poll(parent.as_mut()).is_pending());
    assert!(weak.upgrade().is_none());
    finish.send(()).unwrap();
    assert!(matches!(poll(parent.as_mut()), Poll::Ready(Ok(()))));
    assert_eq!(ticks.cycles.get(), 1);
    assert!(ticks.ready.get());
}

#[test]
fn maintenance_observing_watch_stop_first_still_drains_listener() {
    let ticks = Ticks::default();
    let (tx, rx) = watch::channel(false);
    let stop = tx.clone();
    let (finish, drained) = oneshot::channel();
    let mut parent = Box::pin(supervise(
        pending(),
        async {
            drained.await.unwrap();
            Ok(())
        },
        ticks.driver(rx),
        tx,
    ));
    assert!(poll(parent.as_mut()).is_pending());
    stop.send_replace(true);
    assert!(poll(parent.as_mut()).is_pending());
    assert_eq!(stop.receiver_count(), 0);
    ticks.ready.set(true);
    finish.send(()).unwrap();
    assert!(matches!(poll(parent.as_mut()), Poll::Ready(Ok(()))));
    assert_eq!(ticks.cycles.get(), 0);
}

#[tokio::test]
async fn listener_return_error_and_parent_cancellation_release_real_driver() {
    for result in [
        Some(Ok(())),
        Some(Err(io::Error::other("listener").into())),
        None,
    ] {
        let (tx, rx) = watch::channel(false);
        let (finish, listener) = oneshot::channel();
        let store = Arc::new(Store::new(Default::default()).unwrap());
        let weak = Arc::downgrade(&store);
        let mut parent = Box::pin(supervise(
            pending(),
            async { listener.await.unwrap() },
            maintain(store, rx),
            tx,
        ));
        assert!(poll(parent.as_mut()).is_pending());
        assert!(weak.upgrade().is_some());
        if let Some(result) = result {
            let failure = result.is_err();
            finish.send(result).unwrap();
            let Poll::Ready(actual) = poll(parent.as_mut()) else {
                panic!("listener return must end supervision");
            };
            if failure {
                assert!(matches!(actual, Err(FerriteError::Io(_))));
            } else {
                actual.unwrap();
            }
        } else {
            drop(parent);
            assert!(finish.is_closed());
        }
        assert!(weak.upgrade().is_none());
    }
}

#[test]
fn clock_diagnostics_are_rate_limited_by_monotonic_time() {
    let start = Instant::now();
    assert!(warning_due(None, start));
    assert!(!warning_due(Some(start), start));
    assert!(!warning_due(
        Some(start),
        start + Duration::from_millis(59_999)
    ));
    assert!(warning_due(Some(start), start + Duration::from_secs(60)));
}

#[tokio::test]
async fn unexpected_maintenance_exit_or_panic_stops_bound_listener_and_sessions() {
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
    };
    for panics in [false, true] {
        let config = ServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            ..ServerConfig::default()
        };
        let socket = ferrite_kv::server::listener::bind(&config).await.unwrap();
        let address = socket.local_addr().unwrap();
        let (stop, receiver) = watch::channel(false);
        let (fail, failed) = oneshot::channel();
        let store = Arc::new(Store::new(Default::default()).unwrap());
        let session_shutdown = receiver.clone();
        let session_config = config.clone();
        let server = ferrite_kv::server::listener::run(
            socket,
            config,
            receiver.clone(),
            move |stream, _| {
                ferrite_kv::server::connection::handle_connection(
                    stream,
                    session_config.clone(),
                    store.clone(),
                    session_shutdown.clone(),
                )
            },
        );
        let maintenance = async {
            failed.await.unwrap();
            assert!(!panics, "injected maintenance panic");
        };
        let client = async {
            let mut client = TcpStream::connect(address).await.unwrap();
            client.write_all(b"*1\r\n$4\r\nPING\r\n").await.unwrap();
            let mut pong = [0; 7];
            client.read_exact(&mut pong).await.unwrap();
            assert_eq!(&pong, b"+PONG\r\n");
            fail.send(()).unwrap();
            let mut byte = [0];
            assert_eq!(client.read(&mut byte).await.unwrap(), 0);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(supervise(pending(), server, maintenance, stop), client)
        })
        .await
        .unwrap();
        assert!(matches!(result, Err(FerriteError::Io(_))));
        assert!(*receiver.borrow());
        assert!(TcpStream::connect(address).await.is_err());
    }
}

#[tokio::test]
async fn preflight_shutdown_retains_loader_until_completion_and_discards_result() {
    let (entered, started) = oneshot::channel();
    let (release, resume) = std::sync::mpsc::sync_channel(1);
    let (signal, stopped) = oneshot::channel();
    let mut stopped = Box::pin(async { stopped.await.unwrap() });
    let (disposed, disposal) = oneshot::channel();
    struct Loaded(Option<oneshot::Sender<()>>);
    impl Drop for Loaded {
        fn drop(&mut self) {
            self.0.take().unwrap().send(()).unwrap();
        }
    }
    let mut loading = Box::pin(preflight(
        move || {
            entered.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
            Ok(Loaded(Some(disposed)))
        },
        true,
        ServerConfig::default().shutdown_grace_period,
        stopped.as_mut(),
    ));
    assert!(poll(loading.as_mut()).is_pending());
    tokio::time::timeout(Duration::from_secs(5), started)
        .await
        .unwrap()
        .unwrap();
    signal.send("test").unwrap();
    assert!(poll(loading.as_mut()).is_pending());
    release.send(()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_secs(5), loading)
            .await
            .unwrap()
            .unwrap()
            .is_none()
    );
    assert!(disposal.await.is_ok());
}

#[tokio::test]
async fn preflight_shutdown_wins_when_load_finishes_during_poll() {
    let (signal, stopped) = oneshot::channel();
    let mut stopped = Box::pin(async { stopped.await.unwrap() });
    let result = preflight(
        move || {
            signal.send("test").unwrap();
            Ok(42)
        },
        false,
        ServerConfig::default().shutdown_grace_period,
        stopped.as_mut(),
    )
    .await
    .unwrap();
    assert!(result.is_none());
}

#[cfg(unix)]
#[path = "../tests/support/subprocess_output.rs"]
mod subprocess_output;

#[cfg(unix)]
#[test]
fn stalled_preflight_exits_before_runtime_teardown() {
    use std::{
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Child, Command, Stdio},
        time::Instant as HostInstant,
    };
    use subprocess_output::Drain;
    const CHILD: &str = "FERRITE_TEST_PREFLIGHT_STALL_CHILD";
    if std::env::var_os(CHILD).is_some() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(async {
            let (entered, started) = oneshot::channel();
            let (_release, resume) = std::sync::mpsc::channel::<()>();
            let (signal, stopped) = oneshot::channel();
            let mut stopped = Box::pin(async { stopped.await.unwrap() });
            let grace = ServerConfig::default().shutdown_grace_period;
            let mut loading = Box::pin(preflight(
                move || {
                    entered.send(()).unwrap();
                    resume.recv().unwrap();
                    Ok(())
                },
                true,
                grace,
                stopped.as_mut(),
            ));
            assert!(poll(loading.as_mut()).is_pending());
            started.await.unwrap();
            signal.send("test").unwrap();
            assert!(poll(loading.as_mut()).is_pending());
            eprintln!("preflight loader blocked and cutoff observed");
            tokio::time::advance(grace).await;
            let result = loading.await;
            panic!("stalled loader escaped deadline: {result:?}");
        });
        unreachable!("preflight returned to runtime teardown");
    }

    // Reuse the M7B bounded diagnostic drains. Own and reap the child even
    // when a timeout or assertion interrupts the test.
    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            if self.0.try_wait().unwrap().is_none() {
                self.0.kill().unwrap();
                self.0.wait().unwrap();
            }
        }
    }
    let (stdout, child_stdout) = UnixStream::pair().unwrap();
    let (stderr, child_stderr) = UnixStream::pair().unwrap();
    let mut stdout = Drain::start(stdout);
    let mut stderr = Drain::start(stderr);
    let mut child = Reap(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "maintenance_tests::stalled_preflight_exits_before_runtime_teardown",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .stdin(Stdio::null())
            .stdout(OwnedFd::from(child_stdout))
            .stderr(OwnedFd::from(child_stderr))
            .spawn()
            .unwrap(),
    );
    let deadline = HostInstant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            HostInstant::now() < deadline,
            "preflight subprocess did not exit"
        );
        std::thread::sleep(Duration::from_millis(2));
    };
    stdout.finish(deadline).unwrap();
    stderr.finish(deadline).unwrap();
    stdout.report("preflight stdout");
    stderr.report("preflight stderr");
    assert_eq!(status.code(), Some(1));
    let capture = stderr.capture.lock().unwrap();
    assert!(
        String::from_utf8_lossy(&capture.bytes)
            .contains("preflight loader blocked and cutoff observed")
    );
}

#[tokio::test]
async fn observed_shutdown_prevents_preflight_submission() {
    for blocking in [false, true] {
        let mut signal = Box::pin(std::future::ready("test"));
        let result = preflight(
            || -> Result<(), ConfigError> { panic!("loader submitted after cutoff") },
            blocking,
            ServerConfig::default().shutdown_grace_period,
            signal.as_mut(),
        )
        .await
        .unwrap();
        assert!(result.is_none());
    }
}
