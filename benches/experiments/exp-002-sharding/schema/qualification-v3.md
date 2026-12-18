# ENG-016 passive preparation and first-child admission

These are prospective engineering tolerances for EXP-002. Passing this
screen does not establish thermal equilibrium, host qualification, or a
remedy for window instability, sustained throttling or failed cooldown.
The five-second launch budget needs a later bounded non-workload rehearsal.
There is no new operator approval, timed result or primary execution route.

## Identities and ownership

| Contract | Identity |
| --- | --- |
| Embedded policy | `exp002-preparation-policy-v1` |
| Preparation policy SHA-256 | `0835d790ce7667959e222bc19bbf49af12ebfdd8b445a244b08b9e59f2ca5cb3` |
| Preparation terminal record | `exp002-preparation-v1` |
| Qualification policy | `exp002-qualification-policy-v3` |
| Qualification policy SHA-256 | `c0b8dd393407900eeda90fbb3d83bf3a6fdd01552d7fcc33fc8c14348226dbc4` |
| Evaluator and decision | `exp002-evaluator-v3`, `exp002-pilot-decision-v3` |

The [operator procedure](qualification-v1.md#operator-procedure) requires
fresh inputs. The authorization-v1 envelope binds the entire policy digest,
build, executable identities, revision, plan, destination and retained budget.
Only an exact v3 policy can authorize new or resumed timed work. V1 and v2
replay their original grammar and evaluator. A different schema, field,
approval or evaluator cannot select a fallback. Synthetic records cannot
launch or confer genuine eligibility. Primary execution and public primary
reporting remain disabled.

The bound policy selects a [results-v1](results-v1.md) extension. A new
pilot checks live identities, captures static context and exclusively
creates the approved campaign **before** fingerprint preparation. Its
manifest retains the original provenance and static host fields, with
`baseline` equal to `first-pass-endpoint`. The **first sealed, uninterrupted
PASS** supplies the dynamic host fields from its last observation. Replay
uses this exact reading even if a later guard fails. No accepted endpoint
means no baseline. Later sessions always use their own gate and leave the
original baseline intact. There is no staging tree or second copy.

Under the exclusive campaign lock the supervisor verifies frozen inputs,
replays the ledger, checks live identities and replacement eligibility,
and returns without a new session if complete. Resume replay can itself
reconstruct fingerprints while checking old reports. Only after that
verification can the supervisor reserve and open a new session. Session
opening establishes evidence ownership. It gives no permission to spawn.

## Session grammar and publication

1. A normal `session_start` binds the storage policy and qualification bundle.
   Check pilot resources, fill the verifier cache and reverify the live
   release, experiment tree and complete provenance. Poll SIGINT, SIGTERM
   and campaign or parent SUSPEND before and after preparation, and every
   256 blocks (5,120 descriptors) per uncached stream, including resume
   validation. Poll waits at most every 200 ms during scheduled sleeps.
   These bounds exclude blocking I/O, scheduling delays and time in
   individual checks. Existing cache keys and descriptor bytes are unchanged.
2. Append and fsync up to 25 `preparation_sample` events. Data consists of
   `target_ms`, `start_ns`, `end_ns` and `observation`. Each observation
   contains thermal, power_supply, frequency_policy, platform_profile,
   disks, memory and load_1_5_15_minutes in the host grammar. Record
   an unavailable reading explicitly. An oversized event ends sampling
   without admitting the truncated prefix.
3. Append `preparation_end`. Its exact shape is defined by
   [preparation_record](../supervisor/readiness.py). It binds campaign,
   session, manifest, provenance, configuration, schedule, qualification,
   both policies, count and SHA-256 of the canonical sample-data array.
   It records the readiness verdict and a separate nullable operational
   interruption. Publish `seals/pNNNN.json` exclusively with the same
   journal prefix counts, chain heads and file hashes as a session seal.
   Read back and check the seal and events before admitting any attempt.
4. A denied gate goes directly to session termination. Observed readiness
   failures and incomplete evidence use `readiness_failed` and
   `readiness_inconclusive`. Operational interruption, SUSPEND or resource
   invalidity, provenance mismatch and storage suspension retain their
   existing categories. An operational stop can coexist with an observed
   FAIL. A preparation refusal opens no attempt and adopts no replacement.
   Keep sealed partial evidence. An unwritable terminal or seal, missing
   record, failed publication or torn append prevents admission. Never
   repair, retry or overwrite automatically.
5. After PASS, recheck cancellation, start resources and storage. Apply
   any authorized group replacement. Before the first child, recheck
   executables, frozen artifacts, source and plan, preflight resources
   and reserve the attempt and terminal. Create attempt metadata and
   append its start event. The first attempt's first resource sample
   doubles as the launch observation. The existing telemetry write,
   physical admission and resource checks still apply.
6. At server spawn recheck the preparation seal and journal prefixes,
   evaluate the guard, poll cancellation and SUSPEND and read the final
   monotonic clock before calling Popen. First-attempt outcome field
   `launch` contains the preparation seal digest, attempt origin,
   collection start and completion, final admission-check time and status. Null is allowed
   only for a failed attempt that did not reach the check or own a child.
   The outcome and resource stream use existing attempt checksums and
   the terminal session seal. A crash before publication leaves an
   incomplete attempt. Userspace cannot establish the instant the OS
   schedules a child. Subsequent runs in the session use normal checks.
7. The ordinary sealed session end and explicit resume/replacement rules
   apply. Readiness refusals require investigation. Resumption with work
   requires another independently sealed gate. Multiple sessions cannot
   automatically qualify. V3 adds a preparation criterion to the unchanged
   workload criteria. Qualification replays observations and guard results
   under the shared lock. A missing guard cannot qualify. Decisions bind
   all seals through the existing digest of seal identities.

## Timing and reduction

Use integer monotonic nanoseconds without timestamp rounding. The first
collection start is the origin. Target i is origin + i × 5,000,000,000 ns
for i = 0 through 24. Recompute remaining wait to each absolute target.
A missed start window or excessive collection duration stops sampling.
Never issue catch-up observations. Require target ≤ start ≤ completion
≤ target + 1,000 ms, ordered intervals, adjacent completions at most
6,000 ms apart and final elapsed time 120,000–121,000 ms inclusive.
Clock values are local to a session. UTC remains the audit chronology.

V3 adds `thermal.zone_discovery` to each preparation observation and
attempt sample, including cooldown. Scan `/sys/class/thermal` once for
`thermal_zone*` with the [ENG-015 scan bounds](results-v1.md#pilot-throttle-counter-discovery).
Retain the first 64 matching names in lexical order from the observed
entries. Read both `type` and `temp` for each retained zone, up to 4,096
bytes each. Retain unavailable values at their paths. The scan is
non-atomic. A 65th match means `truncated` (both maps must have 64 entries).
Otherwise an enumeration error or scan limit means `unknown`, and an
exhausted scan means `complete`. No matches give unavailable maps.
Only complete discovery with paired, readable types and temperatures
can identify a unique package sensor. Incomplete zone evidence cannot
mask an independent throttle increase. V1 and v2 omit this field.

For v3, `frequency_policy.discovery` and `power_supply.discovery` each
use the same scan, selection and per-file limits and discovery states as
thermal zones. Enumerate cpufreq `policy*` directories and power supplies
separately. For each inventory read all attributes from the same retained
directories, recording missing files at their paths as unavailable.
Truncation requires 64 entries in every attribute map.

Only a complete, nonempty, paired inventory can supply a control result.
Hash the four frequency attribute maps only with readable governors,
drivers and numeric minimum and maximum frequencies. Require readable
supply types and at least one Mains device. Every Mains device must have
a readable online bit. Any one online establishes online, all zero
establish offline. Status values and non-Mains online values are diagnostic.
Incomplete evidence yields unavailable for that control and preserves
independent failures. Attempt `controls` retain `frequency_discovery` and
`power_discovery` alongside the existing digest and mains result.
Unknown or truncated discovery requires the corresponding result to be
unavailable. V1 and v2 retain their original fields and reduction.

Require one readable x86_pkg_temp sensor with stable path, complete
[ENG-015 per-path counters](qualification-v2.md), online mains, unchanged
readable profile and frequency policy. An increase on any comparable path
fails even with other gaps. Unknown or truncated discovery, missing,
unreadable or changed counter sets and resets prevent PASS. Never sum
duplicate counters. A known control or sensor change fails. Unavailability
and incomplete timing are inconclusive in the absence of a failure.
The final seven scheduled readings (90–120 s) must span at most 5,000 m°C.
Compare endpoint one-minute load to 25% of logical CPU count using exact
decimal arithmetic. Workload qualification retains its affinity-based
load test. Require 4 GiB available at start and endpoint, 2 GiB throughout,
zero configured swap and 3 GiB free on monitored disks plus the applicable
output publication headroom.

The launch observation must satisfy continuing resources and the same
thermal and control requirements against this session's endpoint.
Include its temperature in the seven-reading range. The attempt clock
starts before attempt metadata and journal publication. The first
`resources.jsonl` record is the guard observation. Its `elapsed_ms`
must equal (`end_ns` − `attempt_ns`) / 1,000,000 rounded to the nearest
integer, ties to even. Both recording and replay use the same collection
completion, after sampling controls. Admission cannot exceed the recorded
attempt duration at millisecond precision.

For admission require endpoint completion ≤ `attempt_ns` ≤ `start_ns`
≤ `end_ns` ≤ `admission_ns` ≤ endpoint completion + 5,000,000,000 ns,
including all intervening publication and verification. Only the telemetry
display rounds to milliseconds. A late check still records a denial.
Reject stale preparation without resetting the clock. No absolute
temperature, utilization or fan-speed threshold applies.

## Storage envelope

Use canonical LF-terminated JSON with the existing 65,536-byte ceiling
**including** each event envelope. All journals, seals, failures, previous
sessions, superseded attempts and markers count against the same
262,144,000 logical bytes. No guard sidecar is needed. The initial sample
and launch fields fit within the unchanged attempt limits.

| Reservation | Maximum reserved logical bytes |
| --- | ---: |
| 25 observation events | 1,638,400 |
| Preparation terminal event and prefix seal | 131,072 |
| Added per-session preparation allowance | 1,769,472 |
| With opening, closing and session seal, including failure without an attempt | 1,966,080 |
| With first attempt (20,512,768) | 22,478,848 |
| With optional replacement event too | 22,544,384 |

Initialization reserves actual frozen bytes, a checksum allowance and
the session with preparation (at most 10,485,760 bytes including the
two 4 MiB and one 64 KiB frozen limits). Re-inventory before opening.
Reserve 30 event slots with the first attempt, 31 with replacement,
within 16,384 total. Recheck before replacement and every attempt.
The prospective primary projection adds 1,769,472 to the original
publication reserve, giving 22,478,848 plus the unchanged projected
retention. It does not promise space for arbitrarily many resumptions.

Publication serializes a single temporary file, fsyncs, links exclusively,
unlinks the temporary name and syncs the directory. The new temporary
seal is at most 65,536 bytes, already counted once in the envelope.
The two names share the inode and journal appends have no temporary
copy. Preparation adds one seal file and grows an existing journal.
Retain the physical allowance of 1 MiB plus 32 times the larger of
filesystem block and fragment size for rounding, directory entries,
temporary names and metadata. With 4 KiB units that adds 1,179,648
bytes above logical headroom and the floor. These are admission
allowances, not hard bounds on physical filesystem amplification.
Emergency publication checks remaining space with zero floor for the
preparation terminal and seal plus the ordinary session terminal reserve.
External writes, filesystem faults and quotas can still prevent sealing.
