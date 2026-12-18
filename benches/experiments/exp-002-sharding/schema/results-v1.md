# EXP-002 results-v1

`exp002-results-v1` binds supervisor artifacts to a frozen
`exp002-config-v1` configuration, an `exp002-schedule-v1` schedule and
the accepted [exp002-driver-v1](driver-v1.md) output. Executable modes are
correctness smoke and the [authorized pilot](qualification-v3.md). Python 3.10+ is required. Execution and resume use
Linux procfs for socket ownership, running image identity and worker
observations, and POSIX advisory locks on a local filesystem that supports
file and directory synchronization.

## Encoding and identity

Canonical JSON is ASCII JSON with sorted object keys, compact separators,
ASCII escapes, and a final LF. JSONL files have one canonical object per
complete LF-terminated record. Configuration and schedule identity are
the SHA-256 of their canonical bytes. The plan ID
`exp002-<mode>-<first 24 hex digits of configuration SHA-256>` is stable
for a given configuration. Each new campaign appends a disambiguating
32-hex UUID to its plan ID.

Block IDs are `b01` through `b05` in primary. Workload IDs identify the
distribution, client count and mix. Primary group IDs add the block ID
and identify the four matched shard runs. Pilot group IDs identify case
and matching repetition. A logical run appends shard count and driver
worker count to its group ID. It is stable across retries and scoped by
the campaign. An execution attempt is the tuple of campaign, logical
run and its ordinal `a0001`, `a0002`, etc. Group generation is a
separate positive integer that starts at one.

## Files

```text
<external-output>/<campaign>/
    .lock
    manifest.json
    configuration.json
    schedule.json
    SHA256SUMS
    events.jsonl
    runs.jsonl
    seals/s0001.json
    attempts/<logical-run>/<attempt>/
        metadata.json
        server.stdout
        server.stderr
        driver.stdout
        driver.stderr
        resources.jsonl
        outcome.json
        SHA256SUMS
```

`manifest.json` has `schema`, `driver_schema`, `campaign_id`,
`campaign_mode`, `performance_eligible`, `provenance` and `host`.
Smoke manifests and outcomes always have false performance eligibility.

- `provenance.source` records Git root, revision, branch, upstream
  revision, ahead/behind counts, clean flag, staged-diff identity,
  lockfile hash and the porcelain status, kind and current content hash
  of each tracked change or non-ignored untracked entry. Deleted content
  has a null hash. A symlink hash covers its link target text.
- `provenance.executables` records `server` and `driver` objects with
  resolved `path`, `sha256`, `size_bytes`, `device` and `inode`.
  The resolved paths are passed directly to subprocesses. Identities are
  checked before and after each attempt and at campaign boundaries.
- `provenance.build` records both command argument lists, Rust/Cargo
  versions, target directory and digests of selected build variables,
  with evidence kind `recorded-recipe`. The supervisor records build
  context at invocation. Use the same environment as the recorded build.
  This evidence does not establish a cryptographic build attestation.
- Additional provenance fields record Python version, selected inherited
  runtime variable digests, schemas and configuration/schedule hashes.
  Null environment digests mean absent. The server receives explicit
  bind, shard, worker, color and logging selectors. The driver receives
  its frozen worker argument. Arbitrary inherited variables are omitted.
- The host fields identify OS/kernel, architecture, CPU model and count,
  topology, affinity, frequency policy, memory, disks, limits, cgroups,
  power, thermal readings, load and runtime worker settings.

Each `metadata.json` includes schema, campaign ID, attempt identity,
the entire scheduled row and UTC start timestamp. `outcome.json` records
schema, attempt identity, status and reason, any prior result superseded
by cleanup or provenance failure, elapsed milliseconds and UTC end,
explicit server settings, actual endpoint and effective shards when
observed, Linux-observed server Tokio worker count, echoed driver
invocation, per-stream truncation flags, resource sample count,
per-child PID, termination/forced/reaped flags and exit code, whether
configuration and executable identities were rechecked, report summary
and eligibility. Valid outcome summaries include correctness, warm-up
and cohort pairs, workload fingerprint and whether measurement exists.
Driver stdout is the raw record used for admission. Every retained stream
is created, including empty streams for children that were never launched.

## Journals, generation and checksums

Each event has `sequence` (starting at 1), `previous_sha256` (64 zero
digits at the start), `kind` and `data`. UTC timestamps use ISO 8601.
The previous hash covers the preceding entire canonical event.

| Kind | Data |
| --- | --- |
| `session_start` | Session ordinal and boundary record with UTC, free disk, memory and frozen source/executable identity digests. |
| `attempt_start` | Attempt tuple, start time and metadata hash, persisted before launching children. |
| `attempt_end` | Attempt tuple, terminal status and SHA-256 of the attempt checksum file, appended after cleanup and evidence publication. |
| `group_superseded` | Group ID, previous and active generation, and operator reason. Replacement starts in a new session. |
| `session_end` | Session ordinal, status, reason and boundary observation. |

`runs.jsonl` contains one row per valid terminal attempt with the same
data as `attempt_end` plus a `previous_sha256` chain for run records.
It preserves old valid rows when a generation is superseded. Membership
in the active generation determines whether an otherwise valid row may
contribute to a complete matched group. A failed run has no run journal
row. Cross-check run records against terminal events before using them.

Each `SHA256SUMS` contains lowercase SHA-256, two spaces and relative
filename, in filename order. The top-level checksum file covers the
manifest and both frozen plans. Each attempt checksum file covers all
seven raw, metadata and outcome artifacts. Its digest is also bound to
the terminal event. Every closed session publishes an exclusive seal
with both journal prefix counts, both chain heads and both byte-stream
SHA-256 hashes. Replay verifies all seals and the correspondence between
journals, frozen rows, attempt directories and artifact files. The
checksums detect corruption and inconsistency. Someone with write access
can recompute them, so they provide no cryptographic tamper protection.

Campaign, attempt and seal creation is exclusive. For each immutable
document the supervisor writes and fsyncs a sibling temporary file,
publishes it via an exclusive hard link, removes the temporary name and
fsyncs the containing directory. Directory creation syncs its parent.
Each journal append flushes and fsyncs before the next lifecycle step.
Resource lines flush as collected, then fsync after cleanup. Captured
streams are fsynced when published after cleanup and before their
checksums. An advisory lock excludes concurrent cooperating writers.
Metadata publication, multiple file appends and process actions cannot
form a single atomic transaction. A torn line, orphaned attempt, missing
seal, inconsistent run or start without an end blocks automatic resume.
A supervisor kill or power loss can also lose buffered diagnostics or
leave children running. The supervisor never signals a PID read from
evidence. An operator must investigate and preserve the affected evidence.

## Attempt boundaries and statuses

The supervisor verifies the announced IPv4 loopback listener inode against
the live child before connecting and around its independent RESP2
readiness check. Server and driver run in fresh sessions with a private
attempt working directory. The accepted executables spawn threads
within their own processes. Cleanup sends signals to the direct
`Popen` children and reaps them, never searching for similarly named
processes. There is no isolation from an adversarial program on the same
host or from an arbitrary executable that daemonizes. Linux listener
observations cannot make TCP connect and process-exit detection atomic.

The enclosing deadline is 240 s from attempt start on a monotonic clock.
It reserves 15 s for graceful cleanup and 5 s for forced cleanup. Startup
uses one absolute 10 s readiness deadline from launch. The separate
connection checks use one 5 s deadline from the probe, clipped to the
work deadline. The driver's internal per-operation, setup, barrier,
drain and final deadlines come from driver-v1 and have no CLI overrides.
Frozen timed durations are compatible with the enclosing bound. The
correctness smoke also uses the same external cap. Partial output does
not renew any deadline. Filesystem synchronization and best-effort
post-cleanup publication may outlast the process deadline.

Driver stdout retains at most 3 MiB. Each other child stream retains
64 KiB. Overflow invalidates the attempt, with explicit per-stream
truncation flags. The server readiness transcript is checked again after
cleanup for duplicate and conflicting records. Report admission checks
the exact JSON shape, workload fingerprints reconstructed from the
documented generator, raw counters, mode-specific data, per-client and
per-second reconciliation and histogram bucket, sum, extrema and rank
consistency. Verified driver status establishes that the accepted driver
reports completing its initial and final sweeps and reconciliation.

| Status | Meaning and operational consequence |
| --- | --- |
| `valid` | Verified driver report, owned process cleanup, unchanged run identity and no invalidation. |
| `correctness_failure` | Server readiness semantics or driver correctness reconciliation failed. Stop for investigation. |
| `execution_failure` | Child launch, startup, transport, exit or diagnostic capture failed. Stop for investigation. |
| `invalid_driver_report` | Driver output failed admission. Stop for investigation. |
| `provenance_mismatch` | Frozen identity or observed executable/settings mismatch. Stop for investigation. |
| `resource_invalid` | Filesystem free space, explicitly configured memory floor, telemetry bounds or operator suspension blocked execution. Replace the affected matched group after a terminal invalid attempt. |
| `timeout` | A driver or supervisor deadline expired. Stop for investigation. |
| `interrupted` | SIGINT or SIGTERM; automatic continuation requires explicit resume after recorded cleanup and identity checks. |
| `incomplete` | Reserved terminal category for unknown outcomes. Missing terminal evidence is reported as incomplete and requires operator investigation. |
| `cleanup_failure` | Forced kill, incomplete cleanup, or inability to establish successful normal server shutdown. Stop for investigation. |

Any invalid attempt stops its session. A deliberate resume checks between
sessions and never regenerates the schedule. Accepted logical runs in the
active generation are skipped. Explicit environmental group replacement
increments the generation and executes the full selected group in
frozen row order before continuing outstanding work. Original attempts
and original valid rows remain available. There is no exclusion based
on throughput or latency.

## Resource observations and units

The supervisor samples initially, after driver launch, at a bounded
interval and after cleanup. Records carry monotonic `elapsed_ms`.
The default interval is 1 second and at most 256 records of 64 KiB
each are allowed per attempt. Available disk and memory are monitored
on the output and repository filesystems, as applicable to disk, and on
the build target filesystem when configured. Disk observations use
`shutil.disk_usage` in bytes. Memory and swap use Linux `/proc/meminfo`
KiB converted to bytes. Live process RSS uses `VmRSS` in
`/proc/<pid>/status`, likewise converted. Sampled RSS is a point reading
and can miss short peaks.

CPU model uses `/proc/cpuinfo`, topology and frequency policy use sysfs
(including kHz for cpufreq limits), and CPU affinity uses
`sched_getaffinity`. Process limits use `getrlimit` with native Linux
units per limit (for example bytes for address space, seconds for CPU
time, descriptor count for open files). Cgroup v1/v2 settings use their
native kernel formats (for example microseconds for CPU quota/period,
bytes for memory ceilings, counts for PIDs). Power source and status use
sysfs. Thermal readings use sysfs thermal/hwmon in millidegrees Celsius
and available CPU throttling event counters. Load is the 1/5/15-minute
`getloadavg` result in decimal strings. Missing or unsupported
observations use `"unavailable"`. This is distinct from a measured zero.

### Pilot throttle counter discovery

[Qualification v2](qualification-v2.md) requires `thermal.throttle_discovery`
beside `thermal.throttle_event_counts` in both the frozen host and every
`resources.jsonl` sample, including cooldown. The manifest and attempt
checksums cover these values. The policy bound by the approval and session
seals selects this extension. Historical v1 and unbound records keep the
original thermal fields. Missing or malformed v2 metadata invalidates replay.

The collector scans `cpu*/thermal_throttle/*_throttle_count` under
`/sys/devices/system/cpu`. It processes at most 4,096 directory entries per
directory with one extra probe to detect overflow. It orders discovered
CPU names and then matching filenames lexicographically. Core and package
paths share a 64-file limit. The collector checks for a 65th match without
reading its value. Each retained read still has a 4,096-byte limit.
Unreadable values retain their path and the `"unavailable"` marker.

| Discovery state | Meaning |
| --- | --- |
| `complete` | Enumeration finished within bounds. A scan with no matches records unavailable counters and cannot qualify. |
| `truncated` | At least 65 matches were found. The map must contain exactly 64 entries. Known overflow takes precedence over uncertainty about additional paths. |
| `unknown` | Enumeration failed or exceeded the directory scan budget before overflow could be established. Keep observations obtained from the partial scan. |

A missing throttle directory on a numbered CPU makes discovery unknown.
Other `cpu*` siblings such as `cpufreq` need not have a throttle directory.
The scan is non-atomic. Selection is deterministic for the same discovered
names, but partial scans can expose different subsets. The existing per-line,
sample-count and retained-storage limits still apply.

### Resource floors

The hard free-disk floor is at least 3 GiB. Bound pilots add the
qualification policy's memory floor. Otherwise the optional memory floor
applies only when configured. There are no automatic
thermal or performance cutoffs. The `SUSPEND` marker requests
suspension without assigning a thermal threshold. The preferred primary free-space margin (10 GiB) remains provisional.
The pilot must establish realistic retention and resource margins before
primary authorization.

## Retained storage admission

New campaign manifests include a frozen `storage_policy` object with
`schema: "exp002-retained-storage-v1"` and a positive integer
`budget_bytes`. The default is the plan's 250 MiB provisional evidence
budget. A deliberate override can be chosen only at creation through
`run.py smoke --evidence-budget-bytes N`. On resume,
`--expect-evidence-budget-bytes N` verifies the original value.
There is no in-place extension or deletion policy. The frozen plan
and schedule keep their original identities. Both session boundaries
bind `storage_policy_sha256`. New outcomes record `retained_raw_bytes`
as a map from each stream filename and `resources.jsonl` to its logical
byte length. Replay compares those lengths with the corresponding files
after verification of the attempt checksums. Earlier results-v1
campaigns lack these three additive fields and remain readable. An
unfinished earlier campaign without a frozen budget cannot launch new
attempts in this revision.

The logical budget sums apparent byte lengths of all regular campaign
files, including journals, seals, optional suspension marker, failed
attempts and superseded generations. It is recalculated from the tree
on each next-attempt admission and on resume. The separate allocated-byte
observation sums `st_blocks * 512` for files and directories. Free disk
comes from the output filesystem and changes independently of either
total, including when other processes use the same device. The tree
admits regular files and directories on the output device, with one
link per file when observed at a boundary. No logical limit can
guarantee physical allocation.

| Reservation | Logical bytes |
| --- | ---: |
| Raw driver report | 3,145,728 |
| Resource samples (256 × 65,536) | 16,777,216 |
| Failure diagnostics (three other streams and outcome) | 262,144 |
| Attempt metadata, checksums, two events and accepted-run row | 327,680 |
| **Next attempt total** | **20,512,768** |
| Terminal session event and seal | 131,072 |
| Session-open event, if needed | 65,536 |
| Group-replacement event, if needed | 65,536 |

The logical check reserves a full attempt and required journal/seal
headroom before launching children. Adoption of a replacement
generation also requires admission for its first attempt. Subsequent
attempts within that group are admitted separately. The physical check
requires the configured floor plus the envelope, 1 MiB of slack, and
32 filesystem allocation units. The live check at each telemetry
boundary retains the unwritten portion of that envelope. Checks are
observations. They do not reserve blocks against external writers,
filesystem quotas, unavailable inodes, delayed allocation, copy-on-write
metadata amplification or filesystem faults.

At a sealed boundary insufficient space refuses the next session.
During an open session, an admission failure between attempts publishes
`storage_suspended` and seals without a new child launch, when physical
publication remains possible. Free disk dropping during an attempt causes
a resource-invalid attempt and owned cleanup under the existing
replacement rules. Resume recalculates retained sizes and admits the
next attempt afresh. A budget limit is immutable, so permanent budget
exhaustion leaves an inspectable campaign that cannot make progress
under that policy. External consumption can pass through the reserve
between observations. A torn journal, missing seal, abrupt power loss
or filesystem failure may still leave evidence requiring manual
investigation.

A 300-attempt all-maxima reservation would require about 5.73 GiB
including attempt metadata but before session overhead or replacements.
Admission instead reserves one worst-case attempt at a time under the
frozen 250 MiB total. This keeps the full accepted 3 MiB report and
16 MiB telemetry allowance and may stop a campaign before it finishes.
At 5,098 bytes per sample and 40 samples per attempt, telemetry alone
would use about 58.3 MiB over 300 attempts. This is a planning estimate.
Actual retained sizes, replacement headroom and physical margins need
pilot observations before authorizing the primary.

## Qualification extension

[ENG-014](qualification-v1.md) replaces the proposed build-v1 and pilot
qualification placeholders. Those proposals cannot authorize execution.
[ENG-015](qualification-v2.md) versions the policy, evaluator and decision
within the same evidence format. V1 and v2 qualification are replay-only.
[ENG-016](qualification-v3.md) defines the exact v3 extension, including
the static host and baseline reference, preparation events, prefix seal,
launch outcome, additional reservations and readiness statuses. Its
dynamic host fields reside in the sealed endpoint observation.
Only bound pilots add the exact `qualification` object to the manifest,
`platform_profile` to host observations, `qualification_sha256` to both
session boundaries and `controls` and `cooldown_ms` to every resource
sample. After successful child cleanup, sampling continues through the
five-second cooldown within the same limits and attempt checksum.
The post-cleanup interval is outside the process deadline. Legacy
artifacts retain their prior grammar and cannot be promoted.
