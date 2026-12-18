use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinSet};
use tokio::time::{Instant, timeout_at};

use super::config::{CLEANUP, CONNECT, COORDINATE, Config, Mix, Mode, OPERATION, VERIFY};
use super::metrics::{Counts, Metrics, Window};
use super::oracle::Oracle;
use super::resp::{Connection, PIPELINE, Reply, before};
use super::workload::{
    DBSIZE, Dataset, Descriptor, KEY_COUNT, Op, PING, SEQUENCE_LEN, SMOKE_OPERATIONS, Sequence,
    reserved,
};
use super::{Failure, Fault};

#[derive(Default)]
pub struct Progress {
    pub attempted: Counts,
    pub successful: Counts,
}

pub struct ClientReport {
    pub warmup: Progress,
    pub cohort: Progress,
    pub fingerprint: u64,
    pub metrics: Option<Metrics>,
}

pub struct Report {
    pub clients: Vec<ClientReport>,
    pub sequence_len: usize,
    pub aggregate: Option<Metrics>,
    pub warmup: Counts,
    pub cohort: Counts,
}

struct Client {
    id: usize,
    connection: Connection,
    sequence: Sequence,
    measured_variants: bool,
    warmup: Progress,
    cohort: Progress,
    oracle: Oracle,
    metrics: Option<Metrics>,
}

#[derive(Clone, Copy)]
enum Phase {
    Warmup,
    Cohort,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Self::Warmup => "warmup",
            Self::Cohort => "cohort",
        }
    }
}

pub async fn run(config: &Config) -> Result<Report, Failure> {
    let setup_error = |fault| Failure::new("setup", fault);
    let setup_end = Instant::now() + VERIFY;
    let mut setup = Connection::connect(config.server, setup_end)
        .await
        .map_err(setup_error)?;
    control(&mut setup, PING, Reply::Pong, setup_end)
        .await
        .map_err(setup_error)?;
    control(&mut setup, DBSIZE, Reply::Integer(0), setup_end)
        .await
        .map_err(setup_error)?;
    let dataset = Arc::new(Dataset::prepare().map_err(setup_error)?);
    let initial = Oracle::default();
    sweep(&mut setup, &dataset, Op::Set, &initial, setup_end)
        .await
        .map_err(|(fault, key)| setup_error(fault).key(key))?;
    sweep(&mut setup, &dataset, Op::Get, &initial, setup_end)
        .await
        .map_err(|(fault, key)| setup_error(fault).key(key))?;
    control(
        &mut setup,
        DBSIZE,
        Reply::Integer(KEY_COUNT as i64),
        setup_end,
    )
    .await
    .map_err(setup_error)?;
    setup.finish(setup_end).await.map_err(setup_error)?;
    drop(setup);

    let connect_error = |fault| Failure::new("client_connect", fault);
    let mut connections = reserved(config.clients).map_err(connect_error)?;
    let topology_end = Instant::now() + CONNECT;
    for id in 0..config.clients {
        let connection = Connection::connect(config.server, topology_end)
            .await
            .map_err(|fault| connect_error(fault).client(id))?;
        connections.push(connection);
    }

    let prepare_error = |fault| Failure::new("prepare_workload", fault);
    let sequence_len = match config.mode {
        Mode::Smoke => SMOKE_OPERATIONS,
        Mode::Measure => SEQUENCE_LEN,
    };
    let mut clients = reserved(config.clients).map_err(prepare_error)?;
    for (id, connection) in connections.into_iter().enumerate() {
        clients.push(Client {
            id,
            connection,
            sequence: Sequence::generate(
                config.seed,
                id,
                config.mix,
                config.distribution,
                sequence_len,
            )
            .map_err(|fault| prepare_error(fault).client(id))?,
            measured_variants: config.mix != Mix::GetOnly,
            warmup: Progress::default(),
            cohort: Progress::default(),
            oracle: Oracle::default(),
            metrics: (config.mode == Mode::Measure).then(|| Metrics::new(config.measurement)),
        });
    }

    let clients = execute_phase(clients, &dataset, config.warmup, Phase::Warmup).await?;
    let mut clients = execute_phase(clients, &dataset, config.measurement, Phase::Cohort).await?;

    let final_error = |fault| Failure::new("final_verification", fault);
    let final_end = Instant::now() + VERIFY;
    let mut oracle = Oracle::default();
    for client in &mut clients {
        client
            .connection
            .finish(final_end)
            .await
            .map_err(|fault| final_error(fault).client(client.id))?;
        oracle.merge(&client.oracle);
    }
    oracle
        .reconcile()
        .map_err(|(fault, key)| final_error(fault).key(key))?;
    let mut observer = Connection::connect(config.server, final_end)
        .await
        .map_err(final_error)?;
    sweep(&mut observer, &dataset, Op::Get, &oracle, final_end)
        .await
        .map_err(|(fault, key)| final_error(fault).key(key))?;
    control(
        &mut observer,
        DBSIZE,
        Reply::Integer(KEY_COUNT as i64),
        final_end,
    )
    .await
    .map_err(final_error)?;
    observer.finish(final_end).await.map_err(final_error)?;

    summarize(config, clients, sequence_len).map_err(|fault| Failure::new("metrics", fault))
}

fn summarize(config: &Config, clients: Vec<Client>, sequence_len: usize) -> Result<Report, Fault> {
    let mut reports = reserved(clients.len())?;
    let mut aggregate = (config.mode == Mode::Measure).then(|| Metrics::new(config.measurement));
    let mut warmup = Counts::default();
    let mut cohort = Counts::default();
    for client in clients {
        for progress in [&client.warmup, &client.cohort] {
            if progress.attempted != progress.successful {
                return Err(Fault::Error("incomplete_operation_cohort"));
            }
            if config.mode == Mode::Smoke && progress.successful.total()? != SMOKE_OPERATIONS as u64
            {
                return Err(Fault::Error("incomplete_smoke_cohort"));
            }
        }
        warmup = warmup.merged(client.warmup.successful)?;
        cohort = cohort.merged(client.cohort.successful)?;
        if let (Some(total), Some(client_metrics)) = (&mut aggregate, &client.metrics) {
            client_metrics.verify(client.cohort.successful)?;
            total.merge(client_metrics)?;
        }
        reports.push(ClientReport {
            warmup: client.warmup,
            cohort: client.cohort,
            fingerprint: client.sequence.fingerprint,
            metrics: client.metrics,
        });
    }
    warmup.total()?;
    cohort.total()?;
    if let Some(total) = &aggregate {
        total.verify(cohort)?;
        if total.in_window.total()? == 0 {
            return Err(Fault::Error("no_in_window_completions"));
        }
    }
    Ok(Report {
        clients: reports,
        sequence_len,
        aggregate,
        warmup,
        cohort,
    })
}

async fn control(
    connection: &mut Connection,
    request: &[u8],
    expected: Reply<'_>,
    phase_end: Instant,
) -> Result<(), Fault> {
    before(
        (Instant::now() + OPERATION).min(phase_end),
        "control_timeout",
        async {
            connection.idle_boundary()?;
            connection.write(request).await?;
            if connection.receive().await? != expected {
                return Err(Fault::Error("unexpected_control_reply"));
            }
            connection.idle_boundary()
        },
    )
    .await
}

async fn sweep(
    connection: &mut Connection,
    dataset: &Dataset,
    op: Op,
    oracle: &Oracle,
    phase_end: Instant,
) -> Result<(), (Fault, usize)> {
    for first in (0..KEY_COUNT).step_by(PIPELINE) {
        let mut key = first;
        before(
            (Instant::now() + OPERATION).min(phase_end),
            "dataset_batch_timeout",
            async {
                connection.idle_boundary()?;
                for index in first..first + PIPELINE {
                    key = index;
                    connection
                        .write(dataset.frame(Descriptor::new(op, index), 0))
                        .await?;
                }
                for index in first..first + PIPELINE {
                    key = index;
                    match (op, connection.receive().await?) {
                        (Op::Set, Reply::Ok) => {}
                        (Op::Get, Reply::Bulk(value)) => {
                            oracle.verify_final(dataset, index, value)?
                        }
                        _ => return Err(Fault::Error("unexpected_dataset_reply")),
                    }
                }
                connection.idle_boundary()
            },
        )
        .await
        .map_err(|fault| (fault, key))?;
    }
    Ok(())
}

async fn execute_phase(
    clients: Vec<Client>,
    dataset: &Arc<Dataset>,
    duration: Duration,
    phase: Phase,
) -> Result<Vec<Client>, Failure> {
    let count = clients.len();
    let coordinator = move |fault| Failure::new(phase.name(), fault);
    let mut slots = reserved(count).map_err(coordinator)?;
    slots.resize_with(count, || None);
    let coordination_end = Instant::now() + COORDINATE;
    let (ready_tx, mut ready_rx) = mpsc::channel(count);
    let (start_tx, start_rx) = watch::channel(None);
    let mut tasks = JoinSet::new();
    for client in clients {
        let dataset = Arc::clone(dataset);
        let ready = ready_tx.clone();
        let mut start = start_rx.clone();
        tasks.spawn(async move {
            let failed = |fault| coordinator(fault).client(client.id);
            ready
                .try_send(())
                .map_err(|_| failed(Fault::Error("ready_signal_failed")))?;
            drop(ready);
            let window = before(coordination_end, "barrier_timeout", async {
                let signal = start
                    .wait_for(Option::is_some)
                    .await
                    .map_err(|_| Fault::Error("start_signal_closed"))?;
                signal.ok_or(Fault::Error("start_signal_missing"))
            })
            .await
            .map_err(failed)?;
            client
                .execute(&dataset, window, phase, duration.is_zero())
                .await
        });
    }
    drop(ready_tx);
    let result = async {
        await_ready(&mut tasks, &mut ready_rx, count, coordination_end, phase).await?;
        let duration = if duration.is_zero() { VERIFY } else { duration };
        let start = Instant::now();
        if start >= coordination_end {
            return Err(coordinator(Fault::Timeout("barrier_timeout")));
        }
        let window = Window::new(start, duration);
        start_tx.send_replace(Some(window));
        collect(&mut tasks, slots, window.drain_end, phase).await
    }
    .await;

    match result {
        Ok(clients) => Ok(clients),
        Err(mut failure) => {
            failure.cleanup_complete = abort_and_join(&mut tasks).await;
            Err(failure)
        }
    }
}

async fn await_ready<T: 'static>(
    tasks: &mut JoinSet<Result<T, Failure>>,
    ready: &mut mpsc::Receiver<()>,
    count: usize,
    deadline: Instant,
    phase: Phase,
) -> Result<(), Failure> {
    for _ in 0..count {
        let timeout = Failure::new(phase.name(), Fault::Timeout("barrier_timeout"));
        if Instant::now() >= deadline {
            return Err(timeout);
        }
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(deadline) => return Err(timeout),
            completed = tasks.join_next() => {
                joined(completed, phase)?;
                return Err(Failure::new(phase.name(), Fault::Error("client_exited_at_barrier")));
            }
            ready = ready.recv() => {
                if ready.is_none() {
                    return Err(Failure::new(phase.name(), Fault::Error("ready_channel_closed")));
                }
            }
        }
    }
    Ok(())
}

async fn collect(
    tasks: &mut JoinSet<Result<Client, Failure>>,
    mut slots: Vec<Option<Client>>,
    deadline: Instant,
    phase: Phase,
) -> Result<Vec<Client>, Failure> {
    let failed = |fault| Failure::new(phase.name(), fault);
    for _ in 0..slots.len() {
        let timeout = || failed(Fault::Timeout("phase_drain_timeout"));
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let next = timeout_at(deadline, tasks.join_next())
            .await
            .map_err(|_| timeout())?;
        let client = joined(next, phase)?;
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        let id = client.id;
        slots[id] = Some(client);
    }
    slots
        .into_iter()
        .map(|slot| slot.ok_or_else(|| failed(Fault::Error("missing_client_result"))))
        .collect()
}

fn joined<T>(
    next: Option<Result<Result<T, Failure>, JoinError>>,
    phase: Phase,
) -> Result<T, Failure> {
    match next {
        Some(Ok(result)) => result,
        _ => Err(Failure::new(
            phase.name(),
            Fault::Error("client_join_failed"),
        )),
    }
}

async fn abort_and_join<T: 'static>(tasks: &mut JoinSet<T>) -> bool {
    tasks.abort_all();
    timeout_at(Instant::now() + CLEANUP, async {
        while tasks.join_next().await.is_some() {}
    })
    .await
    .is_ok()
}

impl Client {
    async fn execute(
        mut self,
        dataset: &Dataset,
        window: Window,
        phase: Phase,
        smoke: bool,
    ) -> Result<Self, Failure> {
        let variant = match phase {
            Phase::Warmup => 0,
            Phase::Cohort => 1 + (self.id % 2) as u8,
        };
        let progress = match phase {
            Phase::Warmup => &mut self.warmup,
            Phase::Cohort => &mut self.cohort,
        };
        let mut consumed = 0;
        while !smoke || consumed < SMOKE_OPERATIONS as u64 {
            let descriptor = self.sequence.at(consumed);
            let op = descriptor.op();
            let key = descriptor.key();
            let mut attempt = None;
            let exchange = self
                .connection
                .request(
                    dataset.frame(descriptor, variant),
                    window.deadline,
                    window.drain_end,
                    &mut attempt,
                )
                .await;
            let failed = |fault| {
                Failure::new(phase.name(), fault).client(self.id).operation(
                    op,
                    key,
                    attempt.is_some(),
                )
            };
            if attempt.is_some() {
                progress.attempted.increment(op).map_err(failed)?;
            }
            let Some(completion) = exchange.map_err(failed)? else {
                if smoke {
                    return Err(failed(Fault::Timeout("smoke_phase_timeout")));
                }
                break;
            };

            match (op, completion.reply) {
                (Op::Get, Reply::Bulk(value)) => self
                    .oracle
                    .observe(dataset, key, value, variant != 0 && self.measured_variants)
                    .map_err(failed)?,
                (Op::Set, Reply::Ok) if variant != 0 => self.oracle.acknowledge(key, variant),
                (Op::Set, Reply::Ok) => {}
                _ => return Err(failed(Fault::Error("unexpected_workload_reply"))),
            }
            let (started, parsed) = (completion.started, completion.parsed);
            self.connection.idle_boundary().map_err(failed)?;
            progress.successful.increment(op).map_err(failed)?;
            if let (Phase::Cohort, Some(metrics)) = (phase, &mut self.metrics) {
                metrics
                    .record(window, op, started, parsed)
                    .map_err(failed)?;
            }
            consumed = super::metrics::add(consumed, 1).map_err(failed)?;
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::timeout;

    use super::*;
    use crate::driver::config::{Distribution, Mix};

    const TEST_TIMEOUT: Duration = Duration::from_secs(3);

    #[tokio::test]
    async fn barrier_has_one_absolute_deadline_and_preserves_client_failure() {
        timeout(TEST_TIMEOUT, async {
            let (_send, mut receive) = mpsc::channel(2);
            let mut tasks: JoinSet<Result<(), Failure>> = JoinSet::new();
            tasks.spawn(std::future::pending());
            let failure = await_ready(&mut tasks, &mut receive, 2, Instant::now(), Phase::Warmup)
                .await
                .unwrap_err();
            assert_eq!(failure.fault, Fault::Timeout("barrier_timeout"));
            assert!(abort_and_join(&mut tasks).await);
            assert!(tasks.is_empty());

            tasks.spawn(async {
                Err(Failure::new("warmup", Fault::Error("injected_prestart_failure")).client(1))
            });
            let failure = await_ready(
                &mut tasks,
                &mut receive,
                2,
                Instant::now() + TEST_TIMEOUT,
                Phase::Warmup,
            )
            .await
            .unwrap_err();
            assert_eq!(failure.client_id, Some(1));
            assert_eq!(failure.fault, Fault::Error("injected_prestart_failure"));
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn phase_failure_aborts_inflight_peer_and_closes_both_owned_sockets() {
        timeout(TEST_TIMEOUT, async {
            let dataset = Arc::new(Dataset::prepare().unwrap());
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let endpoint = listener.local_addr().unwrap();
            let mut clients = Vec::new();
            let mut sockets = Vec::new();
            for id in 0..2 {
                let sequence = Sequence::generate(
                    200200,
                    id,
                    Mix::Get95,
                    Distribution::Uniform,
                    SMOKE_OPERATIONS,
                )
                .unwrap();
                let first = dataset.frame(sequence.at(0), 0).to_vec();
                let connection = Connection::connect(endpoint, Instant::now() + TEST_TIMEOUT)
                    .await
                    .unwrap();
                let (socket, _) = listener.accept().await.unwrap();
                sockets.push((socket, first));
                clients.push(Client {
                    id,
                    connection,
                    sequence,
                    measured_variants: true,
                    warmup: Progress::default(),
                    cohort: Progress::default(),
                    oracle: Oracle::default(),
                    metrics: None,
                });
            }
            let fixture = async {
                for (socket, first) in &mut sockets {
                    let mut actual = vec![0; first.len()];
                    socket.read_exact(&mut actual).await.unwrap();
                    assert_eq!(&actual, first);
                    assert_eq!(
                        socket.try_read(&mut [0]).unwrap_err().kind(),
                        std::io::ErrorKind::WouldBlock
                    );
                }
                sockets[0].0.write_all(b"-ERR fixture\r\n").await.unwrap();
                for (socket, _) in &mut sockets {
                    assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
                }
            };
            let (result, ()) = tokio::join!(
                execute_phase(clients, &dataset, Duration::ZERO, Phase::Warmup),
                fixture
            );
            let failure = result.err().unwrap();
            assert_eq!(failure.phase, "warmup");
            assert_eq!(failure.client_id, Some(0));
            assert_eq!(failure.fault, Fault::Error("unexpected_error_reply"));
            assert_eq!(failure.write_attempted, Some(true));
            assert!(failure.cleanup_complete);
        })
        .await
        .unwrap();
    }
}
