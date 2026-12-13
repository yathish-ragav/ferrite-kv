use std::fmt::Display;
use std::io::{self, Write};

use super::Failure;
use super::config::Config;
use super::metrics::{BUCKET_COUNT, Counts, Histogram, MAX_NS, Metrics};
use super::runner::{Progress, Report};
use super::workload::{
    FINGERPRINT_OFFSET, KEY_COUNT, KEY_LEN, VALUE_LEN, VERSION, fingerprint_bytes,
};

pub fn write(
    output: &mut impl Write,
    config: Option<&Config>,
    result: &Result<Report, Failure>,
) -> io::Result<()> {
    write!(
        output,
        "{{\"schema\":\"exp002-driver-v1\",\"configuration\":"
    )?;
    if let Some(config) = config {
        write!(
            output,
            concat!(
                "{{\"mode\":\"{}\",\"server\":\"{}\",\"clients\":{},\"workers\":{},",
                "\"mix\":\"{}\",\"distribution\":\"{}\",\"seed\":{},\"warmup_seconds\":{},",
                "\"measurement_seconds\":{},\"pipeline_depth\":1,\"tcp_nodelay\":true}}"
            ),
            config.mode.name(),
            config.server,
            config.clients,
            config.workers,
            config.mix.name(),
            config.distribution.name(),
            config.seed,
            config.warmup.as_secs(),
            config.measurement.as_secs(),
        )?;
    } else {
        write!(output, "null")?;
    }
    match result {
        Ok(report) => valid(output, report)?,
        Err(failure) => invalid(output, failure)?,
    }
    writeln!(output, "}}")
}

fn invalid(output: &mut impl Write, failure: &Failure) -> io::Result<()> {
    let timeout = failure.fault.is_timeout();
    write!(
        output,
        concat!(
            ",\"status\":\"invalid\",\"correctness\":\"unverified\",\"errors\":{},\"timeouts\":{},",
            "\"workload\":null,\"warmup\":null,\"cohort\":null,\"clients\":null,\"measurement\":null,",
            "\"failure\":{{\"phase\":\"{}\",\"code\":\"{}\",\"cleanup_complete\":{},\"client_id\":"
        ),
        u8::from(!timeout),
        u8::from(timeout),
        failure.phase,
        failure.fault.code(),
        failure.cleanup_complete,
    )?;
    nullable(output, failure.client_id)?;
    write!(output, ",\"operation\":")?;
    if let Some(op) = failure.op {
        write!(output, "\"{}\"", op.name())?;
    } else {
        write!(output, "null")?;
    }
    write!(output, ",\"key_index\":")?;
    nullable(output, failure.key_index)?;
    write!(output, ",\"write_attempted\":")?;
    nullable(output, failure.write_attempted)?;
    write!(output, "}}")
}

fn valid(output: &mut impl Write, report: &Report) -> io::Result<()> {
    let fingerprint = report.clients.iter().fold(
        fingerprint_bytes(FINGERPRINT_OFFSET, b"exp002-clients-v1\0"),
        |hash, client| fingerprint_bytes(hash, &client.fingerprint.to_le_bytes()),
    );
    write!(
        output,
        concat!(
            ",\"status\":\"valid\",\"correctness\":\"verified\",\"errors\":0,\"timeouts\":0,\"failure\":null,",
            "\"workload\":{{\"generator\":\"{}\",\"fingerprint_algorithm\":\"fnv1a64-v1\",",
            "\"fingerprint\":\"{:016x}\",\"key_count\":{},\"key_bytes\":{},\"value_bytes\":{},",
            "\"logical_payload_bytes\":{},\"sequence_length_per_client\":{}}},\"warmup\":"
        ),
        VERSION,
        fingerprint,
        KEY_COUNT,
        KEY_LEN,
        VALUE_LEN,
        KEY_COUNT * (KEY_LEN + VALUE_LEN),
        report.sequence_len,
    )?;
    counts(output, report.warmup)?;
    write!(output, ",\"cohort\":")?;
    counts(output, report.cohort)?;
    write!(output, ",\"clients\":[")?;
    for (id, client) in report.clients.iter().enumerate() {
        separator(output, id)?;
        write!(
            output,
            "{{\"id\":{},\"fingerprint\":\"{:016x}\",\"warmup\":",
            id, client.fingerprint,
        )?;
        progress(output, &client.warmup, report.sequence_len)?;
        write!(output, ",\"cohort\":")?;
        progress(output, &client.cohort, report.sequence_len)?;
        write!(output, ",\"completion\":")?;
        if let Some(metrics) = &client.metrics {
            write!(output, "{{")?;
            completion_counts(output, metrics)?;
            write!(output, "}}")?;
        } else {
            write!(output, "null")?;
        }
        write!(output, "}}")?;
    }
    write!(output, "],\"measurement\":")?;
    if let Some(metrics) = &report.aggregate {
        write!(
            output,
            concat!(
                "{{\"timing\":\"monotonic-parse-v1\",\"window_interval\":\"[start,deadline)\",",
                "\"drain_interval\":\"[deadline,drain_end)\",\"drain_seconds\":{},",
                "\"histogram_layout\":\"integer-ns-log64-v1\",\"histogram_bucket_count\":{},",
                "\"histogram_max_ns\":{},"
            ),
            super::config::DRAIN.as_secs(),
            BUCKET_COUNT,
            MAX_NS,
        )?;
        completion_counts(output, metrics)?;
        write!(output, ",\"latency\":{{\"all\":")?;
        histogram(output, &metrics.all)?;
        write!(output, ",\"get\":")?;
        histogram(output, &metrics.by_op[0])?;
        write!(output, ",\"set\":")?;
        histogram(output, &metrics.by_op[1])?;
        write!(output, "}}}}")
    } else {
        write!(output, "null")
    }
}

fn progress(output: &mut impl Write, progress: &Progress, sequence_len: usize) -> io::Result<()> {
    let consumed = progress
        .successful
        .total()
        .map_err(|_| io::Error::other("operation count overflow"))?;
    write!(output, "{{\"attempted\":")?;
    counts(output, progress.attempted)?;
    write!(output, ",\"successful\":")?;
    counts(output, progress.successful)?;
    write!(
        output,
        ",\"consumed\":{},\"full_cycles\":{},\"next_index\":{}}}",
        consumed,
        consumed / sequence_len as u64,
        consumed % sequence_len as u64
    )
}

fn completion_counts(output: &mut impl Write, metrics: &Metrics) -> io::Result<()> {
    write!(output, "\"in_window\":")?;
    counts(output, metrics.in_window)?;
    write!(output, ",\"late\":")?;
    counts(output, metrics.late)?;
    write!(output, ",\"per_second\":[")?;
    for (index, &second) in metrics.seconds.iter().enumerate() {
        separator(output, index)?;
        counts(output, second)?;
    }
    write!(output, "]")
}

fn histogram(output: &mut impl Write, histogram: &Histogram) -> io::Result<()> {
    write!(
        output,
        "{{\"count\":{},\"sum_ns\":{},\"min_ns\":",
        histogram.count, histogram.sum,
    )?;
    nullable(output, histogram.min)?;
    write!(output, ",\"max_ns\":")?;
    nullable(output, histogram.max)?;
    for percent in [50, 95, 99] {
        write!(output, ",\"p{percent}_ns\":")?;
        nullable(output, histogram.percentile(percent))?;
    }
    write!(output, ",\"buckets\":[")?;
    for (position, (index, count)) in histogram.nonzero().enumerate() {
        separator(output, position)?;
        write!(output, "[{index},{count}]")?;
    }
    write!(output, "]}}")
}

fn counts(output: &mut impl Write, counts: Counts) -> io::Result<()> {
    let [get, set] = counts.0;
    write!(output, "[{get},{set}]")
}

fn nullable(output: &mut impl Write, value: Option<impl Display>) -> io::Result<()> {
    match value {
        Some(value) => write!(output, "{value}"),
        None => write!(output, "null"),
    }
}

fn separator(output: &mut impl Write, position: usize) -> io::Result<()> {
    if position == 0 {
        Ok(())
    } else {
        write!(output, ",")
    }
}
