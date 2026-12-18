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
