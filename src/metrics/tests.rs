use super::*;
use crate::protocol::Encoder;
use std::sync::Arc;

// These independent wire fixtures enumerate the reviewed field order and
// values, including RESP2 framing and the final bulk terminator.
const MEMORY_GOLDEN: &[u8] = concat!(
    "$1826\r\n",
    "# Reliability\r\n",
    "schema_version:1\r\n",
    "backend:memory\r\n",
    "aof_format:na\r\n",
    "aof_policy:na\r\n",
    "phase:starting\r\n",
    "owner_phase:na\r\n",
    "uptime_us:0\r\n",
    "counter_saturated:0\r\n",
    "gauge_saturated:0\r\n",
    "connections_accepted_total:0\r\n",
    "connections_active:0\r\n",
    "connections_closed_total:0\r\n",
    "accept_errors_total:0\r\n",
    "connection_limit_waits_total:0\r\n",
    "handler_panics_total:0\r\n",
    "close_eof_total:0\r\n",
    "close_io_error_total:0\r\n",
    "close_idle_timeout_total:0\r\n",
    "close_frame_timeout_total:0\r\n",
    "close_write_timeout_total:0\r\n",
    "close_login_timeout_total:0\r\n",
    "close_protocol_total:0\r\n",
    "close_auth_budget_total:0\r\n",
    "close_quit_total:0\r\n",
    "close_shutdown_total:0\r\n",
    "close_encode_total:0\r\n",
    "close_setup_total:0\r\n",
    "close_owner_total:0\r\n",
    "close_cancelled_total:0\r\n",
    "frames_decoded_total:0\r\n",
    "protocol_errors_total:0\r\n",
    "command_errors_total:0\r\n",
    "authorization_denied_total:0\r\n",
    "auth_success_total:0\r\n",
    "auth_failure_total:0\r\n",
    "ordinary_started_total:0\r\n",
    "ordinary_results_total:0\r\n",
    "ordinary_rejected_total:0\r\n",
    "responses_written_total:0\r\n",
    "response_write_us_total:0\r\n",
    "resident_entries:0\r\n",
    "resident_payload_bytes:0\r\n",
    "resident_charge_bytes:0\r\n",
    "storage_entry_rejected_total:0\r\n",
    "storage_payload_rejected_total:0\r\n",
    "storage_memory_rejected_total:0\r\n",
    "storage_record_rejected_total:0\r\n",
    "storage_reservation_rejected_total:0\r\n",
    "evicted_live_total:0\r\n",
    "expired_removed_total:0\r\n",
    "maintenance_cycles_total:0\r\n",
    "maintenance_inspected_total:0\r\n",
    "maintenance_removed_total:0\r\n",
    "clock_failure_reports_total:0\r\n",
    "queue_pending:na\r\n",
    "queue_executing:na\r\n",
    "queue_handoff_total:na\r\n",
    "queue_turn_completed_total:na\r\n",
    "queue_discarded_total:na\r\n",
    "queue_reply_lost_total:na\r\n",
    "queue_wait_us_total:na\r\n",
    "aof_appended_sequence:na\r\n",
    "aof_applied_sequence:na\r\n",
    "aof_synchronized_sequence:na\r\n",
    "aof_dirty_records:na\r\n",
    "aof_end_bytes:na\r\n",
    "aof_appends_total:na\r\n",
    "aof_barriers_total:na\r\n",
    "aof_barrier_failures_total:na\r\n",
    "aof_barrier_us_total:na\r\n",
    "aof_replayed_records_total:na\r\n",
    "owner_progress_age_us:na\r\n",
    "owner_failures_total:na\r\n",
    "\r\n",
)
.as_bytes();
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const AOF_MAX_GOLDEN: &[u8] = concat!(
    "$3049\r\n",
    "# Reliability\r\n",
    "schema_version:1\r\n",
    "backend:aof\r\n",
    "aof_format:2\r\n",
    "aof_policy:everysec\r\n",
    "phase:serving\r\n",
    "owner_phase:draining\r\n",
    "uptime_us:18446744073709551615\r\n",
    "counter_saturated:1\r\n",
    "gauge_saturated:1\r\n",
    "connections_accepted_total:18446744073709551615\r\n",
    "connections_active:18446744073709551615\r\n",
    "connections_closed_total:18446744073709551615\r\n",
    "accept_errors_total:18446744073709551615\r\n",
    "connection_limit_waits_total:18446744073709551615\r\n",
    "handler_panics_total:18446744073709551615\r\n",
    "close_eof_total:18446744073709551615\r\n",
    "close_io_error_total:18446744073709551615\r\n",
    "close_idle_timeout_total:18446744073709551615\r\n",
    "close_frame_timeout_total:18446744073709551615\r\n",
    "close_write_timeout_total:18446744073709551615\r\n",
    "close_login_timeout_total:18446744073709551615\r\n",
    "close_protocol_total:18446744073709551615\r\n",
    "close_auth_budget_total:18446744073709551615\r\n",
    "close_quit_total:18446744073709551615\r\n",
    "close_shutdown_total:18446744073709551615\r\n",
    "close_encode_total:18446744073709551615\r\n",
    "close_setup_total:18446744073709551615\r\n",
    "close_owner_total:18446744073709551615\r\n",
    "close_cancelled_total:18446744073709551615\r\n",
    "frames_decoded_total:18446744073709551615\r\n",
    "protocol_errors_total:18446744073709551615\r\n",
    "command_errors_total:18446744073709551615\r\n",
    "authorization_denied_total:18446744073709551615\r\n",
    "auth_success_total:18446744073709551615\r\n",
    "auth_failure_total:18446744073709551615\r\n",
    "ordinary_started_total:18446744073709551615\r\n",
    "ordinary_results_total:18446744073709551615\r\n",
    "ordinary_rejected_total:18446744073709551615\r\n",
    "responses_written_total:18446744073709551615\r\n",
    "response_write_us_total:18446744073709551615\r\n",
    "resident_entries:18446744073709551615\r\n",
    "resident_payload_bytes:18446744073709551615\r\n",
    "resident_charge_bytes:18446744073709551615\r\n",
    "storage_entry_rejected_total:18446744073709551615\r\n",
    "storage_payload_rejected_total:18446744073709551615\r\n",
    "storage_memory_rejected_total:18446744073709551615\r\n",
    "storage_record_rejected_total:18446744073709551615\r\n",
    "storage_reservation_rejected_total:18446744073709551615\r\n",
    "evicted_live_total:18446744073709551615\r\n",
    "expired_removed_total:18446744073709551615\r\n",
    "maintenance_cycles_total:18446744073709551615\r\n",
    "maintenance_inspected_total:18446744073709551615\r\n",
    "maintenance_removed_total:18446744073709551615\r\n",
    "clock_failure_reports_total:18446744073709551615\r\n",
    "queue_pending:18446744073709551615\r\n",
    "queue_executing:18446744073709551615\r\n",
    "queue_handoff_total:18446744073709551615\r\n",
    "queue_turn_completed_total:18446744073709551615\r\n",
    "queue_discarded_total:18446744073709551615\r\n",
    "queue_reply_lost_total:18446744073709551615\r\n",
    "queue_wait_us_total:18446744073709551615\r\n",
    "aof_appended_sequence:18446744073709551615\r\n",
    "aof_applied_sequence:18446744073709551615\r\n",
    "aof_synchronized_sequence:18446744073709551615\r\n",
    "aof_dirty_records:18446744073709551615\r\n",
    "aof_end_bytes:18446744073709551615\r\n",
    "aof_appends_total:18446744073709551615\r\n",
    "aof_barriers_total:18446744073709551615\r\n",
    "aof_barrier_failures_total:18446744073709551615\r\n",
    "aof_barrier_us_total:18446744073709551615\r\n",
    "aof_replayed_records_total:18446744073709551615\r\n",
    "owner_progress_age_us:18446744073709551615\r\n",
    "owner_failures_total:18446744073709551615\r\n",
    "\r\n",
)
.as_bytes();

#[test]
fn m7f_memory_schema_golden_and_budgets() {
    let metrics = Metrics::memory();
    let body = metrics.format(0).unwrap();
    assert_eq!(
        Encoder::default()
            .encode_to_bytes(&Response::bulk(body))
            .unwrap(),
        MEMORY_GOLDEN
    );
    assert_eq!(FIELDS.len(), 73);
    assert!(
        FIELDS
            .iter()
            .all(|(_, name)| name.len() <= 34 && name.is_ascii())
    );
    assert!(std::mem::size_of::<Metrics>() + 2 * std::mem::size_of::<usize>() <= 4096);
    assert!(std::mem::size_of::<ConnectionLifetime>() <= 32);
    // One 3188-byte body and two encoder buffers each with at most twice
    // the maximum body + framing, plus small stack/decimal/Bytes overhead.
    let body = metrics.format(u64::MAX).unwrap();
    assert_eq!(body.capacity(), 3188);
    let encoded = Encoder::default()
        .encode_to_bytes(&Response::bulk(body))
        .unwrap();
    assert!(encoded.len() <= 8192);
    FAIL_FORMAT.set(true);
    assert_eq!(
        metrics.reply(),
        Response::error("ERR reliability metrics unavailable")
    );
    assert!(matches!(metrics.reply(), Response::Bulk(_)));
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[test]
fn m7f_aof_schema_golden_extrema_and_unknown_values() {
    use crate::persistence::{Format, owner::Durability};
    let metrics = Metrics::persistent(Format::V2, Durability::Everysec);
    assert!(
        metrics
            .format(0)
            .unwrap()
            .contains("aof_appended_sequence:na\r\n")
    );
    for (field, _) in FIELDS {
        metrics.set(field, u64::MAX);
    }
    metrics.set(Field::Phase, Phase::Serving as u64);
    metrics.set(OwnerPhase, Phase::Draining as u64);
    metrics.set(OwnerProgressAgeUs, 0);
    metrics.set(CounterSaturated, 1);
    metrics.set(GaugeSaturated, 1);
    metrics.recovered();
    let actual = Encoder::default()
        .encode_to_bytes(&Response::bulk(metrics.format(u64::MAX).unwrap()))
        .unwrap();
    assert_eq!(actual, AOF_MAX_GOLDEN);
    assert!(actual.len() <= 3188);
    for (format, number) in [(Format::V1, "1"), (Format::V2, "2")] {
        for (policy, label) in [
            (Durability::Always, "always"),
            (Durability::Everysec, "everysec"),
            (Durability::Never, "never"),
        ] {
            let m = Metrics::persistent(format, policy);
            let body = m.format(0).unwrap();
            assert!(body.contains(&format!("aof_format:{number}\r\naof_policy:{label}\r\n")));
        }
    }
}

#[test]
fn m7f_saturating_parallel_counters_and_lifetime_guard() {
    let metrics = Arc::new(Metrics::memory());
    metrics.set(FramesDecodedTotal, u64::MAX - 5);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..8 {
                    metrics.inc(FramesDecodedTotal);
                }
            });
        }
    });
    assert_eq!(metrics.get(FramesDecodedTotal), u64::MAX);
    assert_eq!(metrics.get(CounterSaturated), 1);
    assert_eq!(metrics.get(GaugeSaturated), 0);
    metrics.wide(ResidentChargeBytes, u64::MAX as u128 + 1);
    assert_eq!(metrics.get(ResidentChargeBytes), u64::MAX);
    assert_eq!(metrics.get(GaugeSaturated), 1);
    metrics.wide(ResidentChargeBytes, 0);
    assert_eq!(metrics.get(GaugeSaturated), 1);
    let a = ConnectionLifetime::new(Some(metrics.clone()));
    let b = ConnectionLifetime::new(Some(metrics.clone()));
    assert_eq!(metrics.get(ConnectionsActive), 2);
    a.reason(CloseSetupTotal);
    drop(a);
    drop(b);
    assert_eq!(metrics.get(ConnectionsAcceptedTotal), 2);
    assert_eq!(metrics.get(ConnectionsClosedTotal), 2);
    assert_eq!(metrics.get(ConnectionsActive), 0);
    assert_eq!(metrics.get(CloseSetupTotal), 1);
    assert_eq!(metrics.get(CloseCancelledTotal), 1);
    metrics.phase(Field::Phase, Phase::Failed);
    metrics.phase(Field::Phase, Phase::Stopped);
    assert_eq!(metrics.get(Field::Phase), Phase::Failed as u64);
    let independent = Metrics::memory();
    assert_eq!(independent.get(FramesDecodedTotal), 0);
    assert_eq!(independent.get(CounterSaturated), 0);
}

#[test]
fn m7f_collection_has_no_diagnostic_sink_dependency() {
    use std::{
        io,
        sync::atomic::{AtomicUsize, Ordering},
    };
    let writes = Arc::new(AtomicUsize::new(0));
    let observed = writes.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || BrokenOwned(observed.clone()))
        .finish();
    struct BrokenOwned(Arc<AtomicUsize>);
    impl io::Write for BrokenOwned {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(io::Error::other("injected diagnostic failure"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    tracing::subscriber::with_default(subscriber, || {
        tracing::warn!("synthetic sink test");
        let before = writes.load(Ordering::Relaxed);
        assert!(before > 0);
        let m = Metrics::memory();
        m.inc(FramesDecodedTotal);
        assert!(matches!(m.reply(), Response::Bulk(_)));
        assert_eq!(writes.load(Ordering::Relaxed), before);
    });
}
