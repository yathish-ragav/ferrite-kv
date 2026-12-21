//! Fixed, independent runtime observations. No authoritative state is read by a scrape.
use crate::{protocol::Response, storage::StorageError};
use std::{
    fmt::Write,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Field {
    SchemaVersion,
    Backend,
    AofFormat,
    AofPolicy,
    Phase,
    OwnerPhase,
    UptimeUs,
    CounterSaturated,
    GaugeSaturated,
    ConnectionsAcceptedTotal,
    ConnectionsActive,
    ConnectionsClosedTotal,
    AcceptErrorsTotal,
    ConnectionLimitWaitsTotal,
    HandlerPanicsTotal,
    CloseEofTotal,
    CloseIoErrorTotal,
    CloseIdleTimeoutTotal,
    CloseFrameTimeoutTotal,
    CloseWriteTimeoutTotal,
    CloseLoginTimeoutTotal,
    CloseProtocolTotal,
    CloseAuthBudgetTotal,
    CloseQuitTotal,
    CloseShutdownTotal,
    CloseEncodeTotal,
    CloseSetupTotal,
    CloseOwnerTotal,
    CloseCancelledTotal,
    FramesDecodedTotal,
    ProtocolErrorsTotal,
    CommandErrorsTotal,
    AuthorizationDeniedTotal,
    AuthSuccessTotal,
    AuthFailureTotal,
    OrdinaryStartedTotal,
    OrdinaryResultsTotal,
    OrdinaryRejectedTotal,
    ResponsesWrittenTotal,
    ResponseWriteUsTotal,
    ResidentEntries,
    ResidentPayloadBytes,
    ResidentChargeBytes,
    StorageEntryRejectedTotal,
    StoragePayloadRejectedTotal,
    StorageMemoryRejectedTotal,
    StorageRecordRejectedTotal,
    StorageReservationRejectedTotal,
    EvictedLiveTotal,
    ExpiredRemovedTotal,
    MaintenanceCyclesTotal,
    MaintenanceInspectedTotal,
    MaintenanceRemovedTotal,
    ClockFailureReportsTotal,
    QueuePending,
    QueueExecuting,
    QueueHandoffTotal,
    QueueTurnCompletedTotal,
    QueueDiscardedTotal,
    QueueReplyLostTotal,
    QueueWaitUsTotal,
    AofAppendedSequence,
    AofAppliedSequence,
    AofSynchronizedSequence,
    AofDirtyRecords,
    AofEndBytes,
    AofAppendsTotal,
    AofBarriersTotal,
    AofBarrierFailuresTotal,
    AofBarrierUsTotal,
    AofReplayedRecordsTotal,
    OwnerProgressAgeUs,
    OwnerFailuresTotal,
}

const FIELDS: [(Field, &str); 73] = [
    (Field::SchemaVersion, "schema_version"),
    (Field::Backend, "backend"),
    (Field::AofFormat, "aof_format"),
    (Field::AofPolicy, "aof_policy"),
    (Field::Phase, "phase"),
    (Field::OwnerPhase, "owner_phase"),
    (Field::UptimeUs, "uptime_us"),
    (Field::CounterSaturated, "counter_saturated"),
    (Field::GaugeSaturated, "gauge_saturated"),
    (
        Field::ConnectionsAcceptedTotal,
        "connections_accepted_total",
    ),
    (Field::ConnectionsActive, "connections_active"),
    (Field::ConnectionsClosedTotal, "connections_closed_total"),
    (Field::AcceptErrorsTotal, "accept_errors_total"),
    (
        Field::ConnectionLimitWaitsTotal,
        "connection_limit_waits_total",
    ),
    (Field::HandlerPanicsTotal, "handler_panics_total"),
    (Field::CloseEofTotal, "close_eof_total"),
    (Field::CloseIoErrorTotal, "close_io_error_total"),
    (Field::CloseIdleTimeoutTotal, "close_idle_timeout_total"),
    (Field::CloseFrameTimeoutTotal, "close_frame_timeout_total"),
    (Field::CloseWriteTimeoutTotal, "close_write_timeout_total"),
    (Field::CloseLoginTimeoutTotal, "close_login_timeout_total"),
    (Field::CloseProtocolTotal, "close_protocol_total"),
    (Field::CloseAuthBudgetTotal, "close_auth_budget_total"),
    (Field::CloseQuitTotal, "close_quit_total"),
    (Field::CloseShutdownTotal, "close_shutdown_total"),
    (Field::CloseEncodeTotal, "close_encode_total"),
    (Field::CloseSetupTotal, "close_setup_total"),
    (Field::CloseOwnerTotal, "close_owner_total"),
    (Field::CloseCancelledTotal, "close_cancelled_total"),
    (Field::FramesDecodedTotal, "frames_decoded_total"),
    (Field::ProtocolErrorsTotal, "protocol_errors_total"),
    (Field::CommandErrorsTotal, "command_errors_total"),
    (
        Field::AuthorizationDeniedTotal,
        "authorization_denied_total",
    ),
    (Field::AuthSuccessTotal, "auth_success_total"),
    (Field::AuthFailureTotal, "auth_failure_total"),
    (Field::OrdinaryStartedTotal, "ordinary_started_total"),
    (Field::OrdinaryResultsTotal, "ordinary_results_total"),
    (Field::OrdinaryRejectedTotal, "ordinary_rejected_total"),
    (Field::ResponsesWrittenTotal, "responses_written_total"),
    (Field::ResponseWriteUsTotal, "response_write_us_total"),
    (Field::ResidentEntries, "resident_entries"),
    (Field::ResidentPayloadBytes, "resident_payload_bytes"),
    (Field::ResidentChargeBytes, "resident_charge_bytes"),
    (
        Field::StorageEntryRejectedTotal,
        "storage_entry_rejected_total",
    ),
    (
        Field::StoragePayloadRejectedTotal,
        "storage_payload_rejected_total",
    ),
    (
        Field::StorageMemoryRejectedTotal,
        "storage_memory_rejected_total",
    ),
    (
        Field::StorageRecordRejectedTotal,
        "storage_record_rejected_total",
    ),
    (
        Field::StorageReservationRejectedTotal,
        "storage_reservation_rejected_total",
    ),
    (Field::EvictedLiveTotal, "evicted_live_total"),
    (Field::ExpiredRemovedTotal, "expired_removed_total"),
    (Field::MaintenanceCyclesTotal, "maintenance_cycles_total"),
    (
        Field::MaintenanceInspectedTotal,
        "maintenance_inspected_total",
    ),
    (Field::MaintenanceRemovedTotal, "maintenance_removed_total"),
    (
        Field::ClockFailureReportsTotal,
        "clock_failure_reports_total",
    ),
    (Field::QueuePending, "queue_pending"),
    (Field::QueueExecuting, "queue_executing"),
    (Field::QueueHandoffTotal, "queue_handoff_total"),
    (Field::QueueTurnCompletedTotal, "queue_turn_completed_total"),
    (Field::QueueDiscardedTotal, "queue_discarded_total"),
    (Field::QueueReplyLostTotal, "queue_reply_lost_total"),
    (Field::QueueWaitUsTotal, "queue_wait_us_total"),
    (Field::AofAppendedSequence, "aof_appended_sequence"),
    (Field::AofAppliedSequence, "aof_applied_sequence"),
    (Field::AofSynchronizedSequence, "aof_synchronized_sequence"),
    (Field::AofDirtyRecords, "aof_dirty_records"),
    (Field::AofEndBytes, "aof_end_bytes"),
    (Field::AofAppendsTotal, "aof_appends_total"),
    (Field::AofBarriersTotal, "aof_barriers_total"),
    (Field::AofBarrierFailuresTotal, "aof_barrier_failures_total"),
    (Field::AofBarrierUsTotal, "aof_barrier_us_total"),
    (Field::AofReplayedRecordsTotal, "aof_replayed_records_total"),
    (Field::OwnerProgressAgeUs, "owner_progress_age_us"),
    (Field::OwnerFailuresTotal, "owner_failures_total"),
];

// Each line is a fixed ASCII name, colon, at most 20 value bytes and CRLF.
const BODY_CAPACITY: usize = 3188;
const RESPONSE_LIMIT: usize = 8192;
const _: () = {
    let mut bytes = "# Reliability\r\n".len();
    let mut i = 0;
    while i < FIELDS.len() {
        assert!(FIELDS[i].1.len() <= 34);
        bytes += FIELDS[i].1.len() + 23;
        i += 1;
    }
    assert!(bytes + 9 <= BODY_CAPACITY);
    assert!(BODY_CAPACITY + 9 <= RESPONSE_LIMIT);
};

use Field::*;

#[derive(Clone, Copy)]
#[repr(u64)]
pub(crate) enum Phase {
    Recovering,
    Starting,
    Serving,
    Draining,
    Failed,
    Stopped,
}

impl Phase {
    fn name(value: u64) -> &'static str {
        match value {
            0 => "recovering",
            1 => "starting",
            2 => "serving",
            3 => "draining",
            4 => "failed",
            _ => "stopped",
        }
    }
}

pub(crate) struct Metrics {
    values: [AtomicU64; FIELDS.len()],
    created: Instant,
    format: &'static str,
    policy: &'static str,
    baseline_ready: AtomicBool,
}

impl Metrics {
    pub(crate) fn memory() -> Self {
        Self::new("na", "na", Phase::Starting)
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) fn persistent(
        format: crate::persistence::Format,
        policy: crate::persistence::owner::Durability,
    ) -> Self {
        use crate::persistence::{Format, owner::Durability};
        Self::new(
            match format {
                Format::V1 => "1",
                Format::V2 => "2",
            },
            match policy {
                Durability::Always => "always",
                Durability::Everysec => "everysec",
                Durability::Never => "never",
            },
            Phase::Recovering,
        )
    }
    fn new(format: &'static str, policy: &'static str, phase: Phase) -> Self {
        let metrics = Self {
            values: std::array::from_fn(|_| AtomicU64::new(0)),
            created: Instant::now(),
            format,
            policy,
            baseline_ready: AtomicBool::new(false),
        };
        metrics.set(Field::Phase, phase as u64);
        metrics.set(OwnerPhase, Phase::Recovering as u64);
        metrics
    }
    pub(crate) fn get(&self, field: Field) -> u64 {
        self.values[field as usize].load(Relaxed)
    }
    pub(crate) fn set(&self, field: Field, value: u64) {
        self.values[field as usize].store(value, Relaxed);
    }
    pub(crate) fn wide(&self, field: Field, value: u128) {
        if value > u64::MAX as u128 {
            self.set(GaugeSaturated, 1);
        }
        self.set(field, value.min(u64::MAX as u128) as u64);
    }
    pub(crate) fn add(&self, field: Field, amount: u128) {
        if amount == 0 {
            return;
        }
        let atomic = &self.values[field as usize];
        let amount64 = amount.min(u64::MAX as u128) as u64;
        let previous = atomic
            .try_update(Relaxed, Relaxed, |old| Some(old.saturating_add(amount64)))
            .expect("always updates");
        if amount > u64::MAX as u128 || previous.checked_add(amount64).is_none() {
            self.set(CounterSaturated, 1);
        }
    }
    pub(crate) fn inc(&self, field: Field) {
        self.add(field, 1);
    }
    pub(crate) fn duration(&self, field: Field, value: Duration) {
        self.add(field, value.as_micros());
    }
    pub(crate) fn phase(&self, field: Field, next: Phase) {
        let _ = self.values[field as usize].try_update(Relaxed, Relaxed, |old| {
            (old != Phase::Failed as u64 && (old <= next as u64 || matches!(next, Phase::Failed)))
                .then_some(next as u64)
        });
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) fn recovered(&self) {
        self.baseline_ready.store(true, Relaxed);
    }

    pub(crate) fn accounting(&self, entries: usize, payload: usize) {
        self.wide(ResidentEntries, entries as u128);
        self.wide(ResidentPayloadBytes, payload as u128);
        self.wide(ResidentChargeBytes, payload as u128 + 256 * entries as u128);
    }
    pub(crate) fn storage_rejection(&self, error: StorageError) {
        self.inc(match error {
            StorageError::EntryLimitExceeded => StorageEntryRejectedTotal,
            StorageError::PayloadLimitExceeded => StoragePayloadRejectedTotal,
            StorageError::MemoryLimitExceeded => StorageMemoryRejectedTotal,
            StorageError::EvictionRecordLimitExceeded => StorageRecordRejectedTotal,
            StorageError::ReservationFailed => StorageReservationRejectedTotal,
            StorageError::InvalidLimits => return,
        });
    }
    pub(crate) fn maintenance(&self, inspected: usize, removed: usize) {
        self.inc(MaintenanceCyclesTotal);
        self.add(MaintenanceInspectedTotal, inspected as u128);
        self.add(MaintenanceRemovedTotal, removed as u128);
    }
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    pub(crate) fn progress(&self) {
        self.wide(OwnerProgressAgeUs, self.created.elapsed().as_micros());
    }
    fn elapsed_us(&self) -> u64 {
        let micros = self.created.elapsed().as_micros();
        if micros > u64::MAX as u128 {
            self.set(GaugeSaturated, 1);
        }
        micros.min(u64::MAX as u128) as u64
    }
    pub(crate) fn reply(&self) -> Response {
        self.format(self.elapsed_us()).map_or_else(
            || Response::error("ERR reliability metrics unavailable"),
            Response::bulk,
        )
    }
    fn format(&self, elapsed: u64) -> Option<String> {
        // The schema's entire maximum body fits within this reservation. No
        // field can cause growth, and decimal formatting uses stack scratch.
        let mut body = String::new();
        body.try_reserve_exact(BODY_CAPACITY).ok()?;
        #[cfg(test)]
        if FAIL_FORMAT.with(|flag| flag.replace(false)) {
            return None;
        }
        let aof = self.format != "na";
        let baseline_ready = self.baseline_ready.load(Relaxed);
        body.push_str("# Reliability\r\n");
        for (field, name) in FIELDS {
            let value = self.get(field);
            write!(body, "{name}:").ok()?;
            match field {
                SchemaVersion => body.push('1'),
                Backend => body.push_str(if aof { "aof" } else { "memory" }),
                AofFormat => body.push_str(self.format),
                AofPolicy => body.push_str(self.policy),
                Field::Phase => body.push_str(Phase::name(value)),
                OwnerPhase if aof => body.push_str(Phase::name(value)),
                UptimeUs => write!(body, "{elapsed}").ok()?,
                OwnerProgressAgeUs if aof => {
                    write!(body, "{}", elapsed.saturating_sub(value)).ok()?
                }
                OwnerPhase => body.push_str("na"),
                AofAppendedSequence
                | AofAppliedSequence
                | AofSynchronizedSequence
                | AofDirtyRecords
                | AofEndBytes
                    if !baseline_ready =>
                {
                    body.push_str("na")
                }
                field if !aof && field as usize >= QueuePending as usize => body.push_str("na"),
                _ => write!(body, "{value}").ok()?,
            }
            body.push_str("\r\n");
        }
        (body.len() + 9 <= RESPONSE_LIMIT).then_some(body)
    }
}

// The listener creates this before any per-socket checks and transfers it to
// the handler. Unpolled tasks and unwinds still close exactly one lifetime.
pub(crate) struct ConnectionLifetime {
    metrics: Option<std::sync::Arc<Metrics>>,
    reason: AtomicU8,
}
impl ConnectionLifetime {
    pub(crate) fn new(metrics: Option<std::sync::Arc<Metrics>>) -> Self {
        if let Some(m) = &metrics {
            m.inc(ConnectionsAcceptedTotal);
            m.values[ConnectionsActive as usize].fetch_add(1, Relaxed);
        }
        Self {
            metrics,
            reason: AtomicU8::new(CloseCancelledTotal as u8),
        }
    }
    pub(crate) fn metrics(&self) -> Option<&Metrics> {
        self.metrics.as_deref()
    }
    pub(crate) fn reason(&self, reason: Field) {
        self.reason.store(reason as u8, Relaxed);
    }
}
impl Drop for ConnectionLifetime {
    fn drop(&mut self) {
        if let Some(m) = &self.metrics {
            m.inc(FIELDS[self.reason.load(Relaxed) as usize].0);
            m.values[ConnectionsActive as usize].fetch_sub(1, Relaxed);
            m.inc(ConnectionsClosedTotal);
        }
    }
}

#[cfg(test)]
thread_local! { pub(crate) static FAIL_FORMAT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

const _: () = assert!(std::mem::size_of::<Metrics>() + 2 * std::mem::size_of::<usize>() <= 4096);
// The accepted socket is moved into the spawned task, then into its handler
// future. Following layers borrow it; the serve loop also keeps one metrics
// reference. This bounds the added lifetime/timing state independently of
// the decoder, network buffers, request and response storage.
const _: () = assert!(
    2 * std::mem::size_of::<ConnectionLifetime>()
        + 3 * std::mem::size_of::<Option<&ConnectionLifetime>>()
        + std::mem::size_of::<Option<&Metrics>>()
        <= 64
);

#[cfg(test)]
mod tests;
