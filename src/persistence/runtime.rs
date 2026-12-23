//! A connection owns its permit until insertion. From that point through
//! completion or fatal disposal, the queue and then the owner own the turn.
use std::{
    collections::VecDeque,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot, watch};

use super::owner::{Error, FileOwner, monotonic};
use crate::{
    command::{Command, execute_persistent_result},
    config::{PersistenceConfig, ServerConfig},
    metrics::{Field, Metrics, Phase as MetricPhase},
    protocol::Response,
    storage::SystemClock,
};

#[cfg(test)]
thread_local! {
    pub(crate) static QUEUE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

const CAPACITY: usize = 16;
const MAINTENANCE: Duration = Duration::from_millis(10);
const WATCHDOG: Duration = Duration::from_secs(10);
const DRAIN: Duration = Duration::from_secs(10);

struct Request {
    command: Command,
    reply: oneshot::Sender<(Response, bool)>,
    enqueued: Instant,
    _permit: OwnedSemaphorePermit,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Phase {
    Recovering,
    Serving,
    Draining,
    Failed,
}

struct State {
    phase: Phase,
    pending: VecDeque<Request>,
    // While idle, the first instant at which scheduled work will be due.
    // Otherwise, the most recent completed stage or start of pending work.
    progress: Instant,
    drain_by: Option<Instant>,
    finished: bool,
}

impl State {
    fn deadline(&self) -> Instant {
        let limit = self.progress + WATCHDOG;
        self.drain_by.map_or(limit, |end| end.min(limit))
    }
}

pub(crate) struct Queue {
    slots: Arc<Semaphore>,
    state: Mutex<State>,
    work: Condvar,
    monitor: Condvar,
    shutdown: watch::Sender<bool>,
    pub(crate) metrics: Option<Arc<Metrics>>,
    #[cfg(test)]
    readiness: std::sync::OnceLock<Arc<readiness::Trace>>,
}

impl Queue {
    #[cfg(test)]
    pub(crate) fn new() -> Result<Arc<Self>, Error> {
        Self::with_metrics(None)
    }

    pub(crate) fn observed(settings: &PersistenceConfig) -> Result<Arc<Self>, Error> {
        Self::with_metrics(Some(Arc::new(Metrics::persistent(
            settings.format,
            settings.policy,
        ))))
    }

    fn with_metrics(metrics: Option<Arc<Metrics>>) -> Result<Arc<Self>, Error> {
        let mut pending = VecDeque::new();
        pending
            .try_reserve_exact(CAPACITY)
            .map_err(|_| Error::Exhausted)?;
        Ok(Arc::new(Self {
            slots: Arc::new(Semaphore::new(CAPACITY)),
            state: Mutex::new(State {
                phase: Phase::Recovering,
                pending,
                progress: Instant::now(),
                drain_by: None,
                finished: false,
            }),
            work: Condvar::new(),
            monitor: Condvar::new(),
            shutdown: watch::channel(false).0,
            metrics,
            #[cfg(test)]
            readiness: std::sync::OnceLock::new(),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown.subscribe()
    }

    fn handoff(&self, mut request: Request) -> bool {
        let mut state = self.lock();
        if state.phase != Phase::Serving {
            return false;
        }
        // An arrival can end idle time early, never extend an active deadline.
        let now = Instant::now();
        if now < state.progress {
            state.progress = now;
            self.monitor.notify_one();
        }
        request.enqueued = now;
        state.pending.push_back(request);
        if let Some(m) = &self.metrics {
            m.set(Field::QueuePending, state.pending.len() as u64);
            m.inc(Field::QueueHandoffTotal);
        }
        self.work.notify_one();
        true
    }

    pub(crate) async fn execute(&self, command: Command) -> Option<Response> {
        if let Some(m) = &self.metrics {
            m.inc(Field::OrdinaryStartedTotal);
        }
        #[cfg(test)]
        QUEUE_CALLS.with(|calls| calls.set(calls.get() + 1));
        if self.lock().phase != Phase::Serving {
            return None;
        }
        match command {
            Command::Ping(None) => {
                return self.ordinary_result(Response::simple_string("PONG"), false);
            }
            Command::Ping(Some(message)) | Command::Echo(message) => {
                return self.ordinary_result(Response::bulk(message), false);
            }
            _ => {}
        }
        let permit = match self.slots.clone().acquire_owned().await {
            Ok(permit) => permit,
            Err(_) => {
                if self.lock().phase == Phase::Serving {
                    self.stop(true);
                }
                return None;
            }
        };
        let (reply, receive) = oneshot::channel();
        if !self.handoff(Request {
            command,
            reply,
            _permit: permit,
            enqueued: Instant::now(),
        }) {
            return None;
        }
        match receive.await {
            Ok((response, rejected)) => self.ordinary_result(response, rejected),
            Err(_) => {
                // Loss of the sender differs from a disconnected client.
                self.stop(true);
                None
            }
        }
    }

    fn ordinary_result(&self, response: Response, rejected: bool) -> Option<Response> {
        if let Some(m) = &self.metrics {
            m.inc(Field::OrdinaryResultsTotal);
            if rejected {
                m.inc(Field::OrdinaryRejectedTotal);
            }
        }
        Some(response)
    }

    pub(crate) fn drain(&self) {
        self.stop(false);
    }

    fn stop(&self, fatal: bool) {
        let mut state = self.lock();
        let now = Instant::now();
        state.drain_by.get_or_insert(now + DRAIN);
        state.progress = state.progress.min(now);
        if fatal {
            if state.phase != Phase::Failed
                && let Some(m) = &self.metrics
            {
                m.inc(Field::OwnerFailuresTotal);
                m.phase(Field::OwnerPhase, MetricPhase::Failed);
                m.phase(Field::Phase, MetricPhase::Failed);
            }
            state.phase = Phase::Failed;
        } else if state.phase != Phase::Failed {
            state.phase = Phase::Draining;
            if let Some(m) = &self.metrics {
                m.phase(Field::OwnerPhase, MetricPhase::Draining);
                m.phase(Field::Phase, MetricPhase::Draining);
            }
        }
        // No reserved slot can cross this cutoff. Drop queued requests
        // outside the mutex so waking their waiters cannot delay the cutoff.
        let discarded = fatal.then(|| std::mem::take(&mut state.pending));
        if let (Some(discarded), Some(m)) = (&discarded, &self.metrics) {
            m.add(Field::QueueDiscardedTotal, discarded.len() as u128);
            m.set(Field::QueuePending, 0);
        }
        drop(state);
        self.slots.close();
        self.work.notify_one();
        self.monitor.notify_one();
        self.shutdown.send_replace(true);
        drop(discarded);
    }

    fn terminate(&self) -> ! {
        #[cfg(test)]
        if let Some(trace) = self.readiness.get() {
            use std::io::Write;
            let _ = writeln!(
                std::io::stderr().lock(),
                "readiness watchdog termination: {} {:?}",
                trace.context,
                trace.snapshot()
            );
        }
        self.stop(true);
        // A blocked system call cannot be safely cancelled. Do not return
        // to a caller that could start a second writer.
        std::process::exit(1);
    }

    // A late completion must not erase an expired deadline, even if the
    // monitor has not been scheduled yet.
    fn completed(&self) -> MutexGuard<'_, State> {
        let mut state = self.lock();
        let now = Instant::now();
        if now >= state.deadline() {
            drop(state);
            self.terminate();
        }
        state.progress = now;
        if let Some(m) = &self.metrics {
            m.progress();
        }
        state
    }

    fn progress(&self) -> bool {
        let state = self.completed();
        matches!(state.phase, Phase::Draining | Phase::Failed)
    }

    fn publish(&self) -> bool {
        let mut state = self.completed();
        if state.phase != Phase::Recovering {
            return false;
        }
        state.phase = Phase::Serving;
        if let Some(m) = &self.metrics {
            m.phase(Field::OwnerPhase, MetricPhase::Serving);
            m.phase(Field::Phase, MetricPhase::Starting);
        }
        true
    }

    // Stop, barriers and completed maintenance cycles take priority over
    // the FIFO. FileOwner also rechecks the barrier inside each turn.
    fn next(&self, maintenance: Instant, sync: Option<Instant>) -> Turn {
        let mut state = self.lock();
        loop {
            if Instant::now() >= state.deadline() {
                drop(state);
                self.terminate();
            }
            let now = monotonic();
            match state.phase {
                Phase::Failed | Phase::Recovering => return Turn::Failed,
                Phase::Draining if state.pending.is_empty() => return Turn::Close,
                _ => {}
            }
            if sync.is_some_and(|at| at <= now) {
                return Turn::Sync;
            }
            if state.phase == Phase::Serving && maintenance <= now {
                return Turn::Maintain;
            }
            if let Some(request) = state.pending.pop_front() {
                if let Some(m) = &self.metrics {
                    m.set(Field::QueuePending, state.pending.len() as u64);
                    m.set(Field::QueueExecuting, 1);
                    m.duration(Field::QueueWaitUsTotal, request.enqueued.elapsed());
                }
                return Turn::Command(request);
            }
            let wake = sync.map_or(maintenance, |at| at.min(maintenance));
            state.progress = wake;
            state = self
                .work
                .wait_timeout(state, wake - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn drive(&self, owner: &mut FileOwner) -> Result<(), Error> {
        let mut maintenance = monotonic() + MAINTENANCE;
        let mut warn_after = monotonic();
        loop {
            match self.next(maintenance, owner.sync_deadline()?) {
                Turn::Failed => return Err(Error::Stopped),
                Turn::Close => return Ok(()),
                Turn::Sync => owner.sync_if_due()?,
                Turn::Maintain => {
                    owner.maintain()?;
                    if monotonic() >= warn_after && owner.take_clock_failure() {
                        if let Some(m) = &self.metrics {
                            m.inc(Field::ClockFailureReportsTotal);
                        }
                        tracing::warn!("expiration clock unavailable since previous check");
                        warn_after = monotonic() + Duration::from_secs(60);
                    }
                    maintenance = monotonic() + MAINTENANCE;
                }
                Turn::Command(request) => {
                    let executing = Executing(self.metrics.as_deref());
                    let response = execute_persistent_result(request.command, owner)?;
                    if self.completed().phase == Phase::Failed {
                        return Err(Error::Stopped);
                    }
                    if let Some(m) = &self.metrics {
                        m.inc(Field::QueueTurnCompletedTotal);
                    }
                    drop(executing);
                    // Release admission capacity before the receiver can observe completion.
                    drop(request._permit);
                    // A receiver can vanish even before the append begins.
                    if request.reply.send(response).is_err()
                        && let Some(m) = &self.metrics
                    {
                        m.inc(Field::QueueReplyLostTotal);
                    }
                    continue;
                }
            }
            self.progress();
        }
    }

    fn run(
        self: &Arc<Self>,
        open: impl FnOnce() -> Result<FileOwner, Error>,
        ready: oneshot::Sender<()>,
    ) -> Result<(), Error> {
        match self.lock().phase {
            Phase::Draining => return Ok(()),
            Phase::Failed => return Err(Error::Stopped),
            _ => {}
        }
        let mut owner = match open() {
            Err(Error::Stopped) if self.lock().phase == Phase::Draining => return Ok(()),
            result => result?,
        };
        #[cfg(test)]
        readiness::start(readiness::Stage::ReadinessPublication);
        // Close admission before unwinding the file owner on a failed turn.
        let mut guard = FailureGuard(Some(self));
        if self.publish() {
            let sent = ready.send(());
            if sent.is_err() {
                self.drain();
            }
            #[cfg(test)]
            readiness::end(if sent.is_ok() {
                readiness::Stage::Ready
            } else {
                readiness::Stage::ReadinessReceiverClosed
            });
            #[cfg(test)]
            readiness::leave();
            self.drive(&mut owner)?;
        }
        if self.lock().phase == Phase::Failed {
            return Err(Error::Stopped);
        }
        guard.0 = None;
        #[cfg(test)]
        if let Some(trace) = self.readiness.get() {
            readiness::leave();
            trace.start(readiness::Stage::OwnerClose);
        }
        let result = owner.close();
        #[cfg(test)]
        if result.is_ok()
            && let Some(trace) = self.readiness.get()
        {
            trace.end(readiness::Stage::OwnerClose);
        }
        result?;
        if self.lock().phase == Phase::Failed {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    fn watch(&self) {
        let mut state = self.lock();
        while !state.finished {
            let Some(remaining) = state.deadline().checked_duration_since(Instant::now()) else {
                drop(state);
                self.terminate();
            };
            state = self
                .monitor
                .wait_timeout(state, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Called on the blocking pool. The scope retains join responsibility
    /// even when the asynchronous parent or its result receiver disappears.
    pub(crate) fn supervise(
        self: Arc<Self>,
        config: ServerConfig,
        settings: PersistenceConfig,
        ready: oneshot::Sender<()>,
    ) -> Result<(), Error> {
        let observer = self.clone();
        self.supervise_open(
            || {
                FileOwner::open_with_metrics(
                    &settings.directory,
                    settings.mode,
                    settings.policy,
                    super::ReplayOptions {
                        format: settings.format,
                        limits: config.storage_limits,
                        shards: config.storage_shards,
                        policy: settings.memory,
                    },
                    SystemClock,
                    Some(Box::new(move || observer.progress())),
                    self.metrics.clone(),
                )
            },
            ready,
        )
    }

    fn supervise_open(
        self: &Arc<Self>,
        open: impl FnOnce() -> Result<FileOwner, Error> + Send,
        ready: oneshot::Sender<()>,
    ) -> Result<(), Error> {
        #[cfg(test)]
        if let Some(trace) = self.readiness.get() {
            trace.supervisor(1);
        }
        let result = thread::scope(|scope| {
            let worker = thread::Builder::new()
                .name("ferrite-aof".into())
                .spawn_scoped(scope, || {
                    #[cfg(test)]
                    readiness::enter(self.readiness.get());
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        self.run(open, ready)
                    }));
                    #[cfg(test)]
                    if let Some(trace) = self.readiness.get() {
                        trace.owner(match &result {
                            Ok(Ok(())) => 2,
                            Ok(Err(_)) => 3,
                            Err(_) => 4,
                        });
                    }
                    let result = result.unwrap_or(Err(Error::Stopped));
                    if result.is_err() {
                        self.stop(true);
                    }
                    self.completed().finished = true;
                    if result.is_ok()
                        && let Some(m) = &self.metrics
                    {
                        m.phase(Field::OwnerPhase, MetricPhase::Stopped);
                    }
                    self.monitor.notify_one();
                    result
                })?;
            self.watch();
            worker.join().map_err(|_| Error::Stopped)?
        });
        if result.is_err() {
            self.stop(true);
        }
        #[cfg(test)]
        if let Some(trace) = self.readiness.get() {
            trace.supervisor(if result.is_ok() { 2 } else { 3 });
        }
        result
    }
}

struct Executing<'a>(Option<&'a Metrics>);
impl Drop for Executing<'_> {
    fn drop(&mut self) {
        if let Some(m) = self.0 {
            m.set(Field::QueueExecuting, 0);
        }
    }
}

// The insertion timestamp, typed result tag and executing guard share the
// per-turn budget with the covering barrier observation on the owner.
const _: () = assert!(
    std::mem::size_of::<Request>()
        - std::mem::size_of::<(Command, oneshot::Sender<Response>, OwnedSemaphorePermit)>()
        + std::mem::size_of::<(Response, bool)>()
        - std::mem::size_of::<Response>()
        + std::mem::size_of::<Executing<'_>>()
        <= 32
);

struct FailureGuard<'a>(Option<&'a Queue>);
impl Drop for FailureGuard<'_> {
    fn drop(&mut self) {
        if let Some(queue) = self.0 {
            queue.stop(true);
        }
    }
}

enum Turn {
    Failed,
    Close,
    Sync,
    Maintain,
    Command(Request),
}

#[cfg(test)]
pub(super) mod readiness;
#[cfg(test)]
mod tests;
