# EXP-003 — Final-server evaluation

Initial correctness fixture only. EXP-002 remains unchanged. The Python
fixture is not a timed load generator and must not be used to report
throughput or latency. The timed driver and supervised campaign are pending.

Run unit tests with `python3 -B -m unittest discover -s
benches/experiments/exp-003-final-server -q` from the repository root.

`smoke.py --port PORT --fresh-private-server` requires an exclusively owned,
new, empty, loopback-only server. It writes 10,000 binary-safe keys and leaves
them in the disposable instance. Never point it at a shared server. It checks
all final values, reply types, and cardinality, with pipeline depths 1 and 16.
It does not establish concurrent correctness, TTL, durability or performance.

## Primary memory-only protocol (prospective)

The scheduler supersedes the initial fixture-only status above. Four paired
repetitions of six rows (48 trials): GET and SET at 1 and 16 clients, mixed
95/5 at 16 clients, and mixed 95/5 at 16 clients with pipeline 16. Other rows
use pipeline 1. Fresh instances, 10,000 keys, 16-byte keys, 256-byte values,
5-second warmup and 10-second measurement; disjoint client key ranges.
Engine order is balanced within each row. No automatic retries.

Retain the existing screened network configuration: native Ferrite loopback
versus Redis 7.4.2 Alpine Docker published loopback port. This is an
end-to-end configuration comparison, not an isolated engine comparison.
Do not infer engine-only overhead or extrapolate to shared hot keys.
Host networking is not qualified and is not part of this protocol.

Entry RAM/disk floors 4/10 GiB; running floors 2/8 GiB. Evidence must share
the monitored filesystem. Zero throttle-counter change, temperature below
85 C, sampling gap at most 2.5 s within monitored phases, cooldown 5–120 s
within 5 C of baseline, admission idle fraction at least 75%. Within-window
IQR/mean and half drift at most 10%, maximum deviation 25%; per-engine row
range/median at most 15%. Late operations at most 0.1% per trial and 0.05%
across campaign, relative to counted operations. Fail closed; retain evidence.

Report individual rates, median, relative range, median of trial batch
latency percentile upper bounds (not pooled or per-command percentiles),
and sampled driver-lifetime CPU/RSS. Locked release build and hashes are
recorded, not a hermetic build attestation. Startup and phase boundaries
are not continuously sampled. Hybrid CPU scheduling is uncontrolled.

This is a compact primary matrix, not full M8 acceptance. Shard scaling,
TTL/maintenance, DBSIZE, persistence, idle memory and historical EXP-002
remain separate obligations. EXP-002 failed qualification; no primary run
was performed and these results cannot retroactively qualify it.

### Controlled placement revision

The unrestricted primary attempt failed stability qualification. A subsequent
paired SET-only diagnostic at revision 2ac0522 produced zero stable unrestricted
trials and three stable pinned trials (median 74613.8 versus 84168.4 ops/s).
This supports controlled placement, not a claim of isolated migration causality.
The revised campaign uses native taskset for Ferrite and the driver, Docker
cpuset for Redis, server CPUs 0–3 and driver CPUs 4–7, two physical P-cores each
on the recorded host. These are not exclusive reservations. The network paths
and statistical thresholds remain unchanged. Historical pilots remain unrestricted.
Run campaign.py --screen --output PATH for one pair per row (12 trials) before
primary execution. Screening is not primary evidence or repeatability proof.

Pre-trial recovery and admission share one 120-second budget. After at least
five seconds, recovered samples spanning at least two seconds are required,
with no intervening sampled recovery violation and at least 75% host CPU idle.
Every sample is preserved in the admission JSONL. Hard guard failures and
excess background CPU load abort; measured workloads are never retried.
Final cooldown is unchanged.

### Practical descriptive study

Run `campaign.py --practical-row N --output PATH` for N=0 through 5,
with a fresh output directory per group. Three paired repetitions per row
use seeds 42–44; order alternates, with one extra first position per row.
Safety, correctness, per-trial late and identity gates remain mandatory.
Statistical instability is recorded, not discarded; variable groups are
flagged using the original within-window and relative-range thresholds.
A failed group is not a completed comparison; preserve its evidence.
The original primary campaign and its aggregate gates remain unchanged.
This study is descriptive, not formal qualification.

### Final-server shard scaling (descriptive)

Use `campaign.py --shard-scaling --output NEW_DIRECTORY` (add `--plan-only`
for a dry run). This is a separate Ferrite-only study: three repetitions of
GET-only and 95/5 mixed at 1, 4, 16 and 64 shards, 16 clients, pipeline 1.
Fresh 16-shard controls are included. Configuration order rotates and workload
order alternates; three repetitions do not fully balance order effects.
The same safety, affinity, correctness and per-trial late gates apply, with
an additional study-wide 0.05% late gate. Variability is descriptive, not a
reason to discard trials. Startup logs must confirm the configured shard count.
No Redis container is required. This does not qualify historical EXP-002.
