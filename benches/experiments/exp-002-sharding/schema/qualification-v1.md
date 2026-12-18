# ENG-014 pilot qualification and authorization

V1 is retained for historical replay. [ENG-015](qualification-v2.md)
documents the v1 thermal limitations. [ENG-016](qualification-v3.md)
specifies preparation for new pilots.

This is a pre-measurement policy for the accepted Linux host and EXP-002
plans. No operator approval, host qualification or performance result is
included. The [research estimands](../METHODOLOGY.md) are unchanged.

## Evidence chain

The state sequence is clean synchronized source, isolated release build,
explicit pilot approval, admitted pilot, sealed evidence, then independent
evaluation. Only a real PASS permits a request for separate primary
approval. Primary execution and public primary results remain disabled.

Use [results-v1 canonical JSON](results-v1.md#encoding-and-identity) for
each record. A digest covers the canonical bytes including the final LF.
The reader requires a regular file, an exact field set and types, unique
keys, integer numbers and a maximum of 65,536 bytes per input or 262,144
bytes per decision. Times use UTC with milliseconds and `+00:00`.
Identities use lowercase SHA-256 hex except the 40-digit Git revision.
Publication uses a file sync, exclusive link and directory sync. A changed
input requires a fresh record. Hashes establish consistency. They cannot
authenticate an operator, attest a builder, or detect someone rewriting
an entire history and its hashes. Protect these files independently.

The normative input shapes are in
[supervisor/qualification.py](../supervisor/qualification.py). The decision
shape is in [analysis/qualification.py](../analysis/qualification.py).

| Schema | Contents and checks |
| --- | --- |
| `exp002-build-evidence-v2` | `kind`, `source`, `experiment_sha256`, `executables`, `build`, `target`, `started_utc`, `completed_utc`, `exit_codes`. A release needs a clean index, tracked and nonignored untracked state, branch `m2/command-storage`, HEAD equal to the local upstream and zero divergence. Refresh and review upstream before starting. The source includes the lockfile digest. Experiment identity hashes the path-to-file-digest map for the tracked experiment tree and `examples/exp002.rs`. |
| `exp002-qualification-policy-v1` | Historical `POLICY_V1`, including both configuration and schedule digests, evaluator v1, correctness rule, worker, window, late, environment, memory and storage thresholds. No runtime policy override. |
| `exp002-pilot-authorization-v1` | `mode`, `approval`, `operator`, `approved_utc`, `campaign_id`, `destination`, `source_revision`, `build_sha256`, `executables`, `configuration_sha256`, `schedule_sha256`, `policy_sha256`, `storage_policy`. The operator explicitly approves a pilot and output root. The issuer binds one fresh plan ID with a UUID suffix and its absolute destination. The approval must be `operator-approved` for execution. |
| `exp002-pilot-decision-v1` | `evaluator`, `evidence_class`, `inputs`, `evidence_sha256`, `criteria`, `projection`, `primary_configuration_sha256`, `primary_schedule_sha256`, `status`, `eligible_for_primary_approval`. Inputs identify the campaign, active logical/group/attempt/generation tuples, source revision, final session time, final seal and digest of all seal identities, frozen checksums, both journals, build, authorization, policy, configuration and schedule. Each criterion records its ID, rule, observations, availability, status, evidence digest and reason. |
| `exp002-primary-authorization-v1` | Same approval fields for a separate primary destination, operator decision, mode and plan, plus `decision_sha256`, `pilot_evidence_sha256`, `projected_bytes` and `headroom`. Validation replays the pilot and requires an identical recomputed real PASS, the same live build and current identities, approval after the pilot, and physical projection headroom. There is no primary issuer or launch route. |

The build uses a previously nonexistent, canonical, external
`CARGO_TARGET_DIR`. Both accepted commands must return zero in order,
`cargo build --locked --offline --release` then the same command with
`--example exp002`. The builder checks resources before each command and
records the successful pair, source before and after, Rust/Cargo verbose
versions, native Rust host triple, build recipe and the existing
[allowlisted environment digests](../supervisor/provenance.py). It records
resolved paths, device, inode, size and byte hashes for both release
images. Use the native toolchain without cross-target configuration.
An isolated target does not isolate local Cargo configuration or attest
all toolchain inputs. No full environment dump is collected.

A new pilot embeds `{build,policy,approval}` as `manifest.qualification`.
Its digest appears in each sealed session boundary. The host includes
`platform_profile`. Each pilot sample adds `controls` with
`frequency_sha256`, `mains` and `platform_profile`, and `cooldown_ms`,
null except at recovery. Source and executable checks run again before
workload attempts. Historical evaluation uses the recorded identities
under a shared lock with before/after inventory checks. Original binaries
and source paths are optional for inspection. Old unbound evidence can
be inspected but cannot qualify. The isolated `synthetic-test` build,
source and approval class cannot launch or confer eligibility, even
when its simulated criteria pass.

## Decision rules

The following cutoffs are prospective engineering choices for a short
single-host pilot. They carry no statistical significance interpretation.
All comparisons are inclusive at the allowed limit. FAIL dominates
INCONCLUSIVE, which dominates PASS. Missing required observations,
resets and unresolved contrasts cannot qualify. Corrupt, contradictory
or unsealed artifacts are rejected before evaluation. Preserve them for
investigation. Validly recorded failures can produce a decision.

* **Correctness.** Require the exact 14 active schedule rows in a single
  sealed successful session with no excluded attempts. Replay checks
  identifiers, matched generations, both 32,768-key sweeps, responses,
  reports, process cleanup, provenance, checksums and journal seals.
  Execution, report, correctness, cleanup or provenance failures fail.
  A partial, resumed or superseded pilot requires review even after
  replacement because changing conditions can bias the comparisons.
* **Workers.** For P4 and P5 separately, pair four and eight workers
  within each of the two matched repetitions and generation. Equal
  durations make the throughput gain exactly `(N8 − N4) / N4` using
  in-window successes. Retain four only if all four gains are at most
  5%. Both gains over 5% for either case fail and call for review of a
  new eight-worker plan. One exceedance in a case is inconclusive
  absent a failure elsewhere. Missing pairs or unusable denominators
  are inconclusive. Five percent screens for a repeatable material
  difference without reacting to every small change. The shared,
  heterogeneous CPU precludes attribution to server saturation.
* **Warm-up and measurement.** Require at least one warm-up success
  per client. Only phase totals are available for warm-up. Use all
  ten complete one-second measurement bins, including the first and
  last. No drain or partial bins enter. Missing bins are inconclusive
  when evaluable, malformed reports are rejected. Require every bin
  positive, interpolated IQR / median at most 10%, each absolute
  deviation / median at most 25%, and absolute difference of the two
  five-second sums / first sum at most 10%. This screens typical
  variation, isolated stalls and sustained drift separately. A breach
  fails and requires duration review. Ten seconds cannot establish
  steady state or a sufficient warm-up.
* **Late operations.** Divide validated late drain successes by all
  successful cohort completions including those late successes. Limit
  each run to 1,000 per million and the ratio of pooled counts to 500
  per million. This limits end effects to a small fraction of work
  while allowing occasional outstanding requests at depth one.
  An unavailable denominator is inconclusive. Latency keeps drain
  samples and throughput uses only in-window successes.
* **Operating conditions.** Require online mains, unchanged ACPI
  platform profile and unchanged cpufreq governor, driver and min/max
  policy settings. No recorded throttle counter may increase. A reset,
  changed sensor set or unavailable required control is inconclusive.
  Initial one-minute load must be at most 25% of the affinity CPU count
  to leave scheduling room. Load includes other tasks and I/O wait,
  and in-run load cannot isolate background work. Dynamic clock rates,
  per-core power and continuous throttle state are unavailable.
* **Recovery.** Sample through post-cleanup cooldown. Require an endpoint
  after at least 5,000 ms with the single `x86_pkg_temp` reading at most
  5,000 millidegrees Celsius above the initial host value. This allows
  small fluctuations while screening heat accumulation. Require at
  least 20 seconds of coverage, including at least 15 before recovery,
  and gaps at most 2,500 ms including the edges. This allows scheduling
  jitter at the one-second cadence. Missing coverage, endpoint or
  package temperature is inconclusive. Sampling cannot exclude brief
  excursions. No power or thermal setting is changed.
* **Operational safety.** Require at least 4 GiB MemAvailable at start
  and 2 GiB throughout observations, with zero configured swap. The
  initial margin leaves room for setup, the lower floor guards against
  pressure on a swapless host. Sampled process RSS is diagnostic and
  can miss peaks. Preserve the 3 GiB physical floor on monitored disks
  and all [ENG-013 reservations](results-v1.md#retained-storage-admission).
  Missing safety readings can prevent launch even before evaluation.
  The preferred primary starting margin of 10 GiB is advisory.

### Primary storage projection

Use separate observed maxima across retained attempts for report bytes
R, combined other streams L, telemetry count N and canonical sample size
B. The planning rule in logical bytes is

```text
per_attempt = 2R + L + (N + 12)B + 32768
projected   = 5242880 + ceil(304 × per_attempt × 1.25)
required    = projected + 20512768 + 131072 + 65536
```

Doubling the report allows growth across the longer measurement.
Twelve more samples cover ten extra seconds and two extra observations.
The estimate adds 32 KiB per attempt for metadata, 5 MiB fixed, one
four-run replacement group and 25% uncertainty. The final terms reserve
a full next attempt including failure diagnostics, terminal publication
and session opening. Require at most 262,144,000 bytes. This provisional
250 MiB envelope is immutable. The primary contract separately checks
free space for the floor, projection with reserves, 1 MiB slack and
32 allocation units. Neither calculation guarantees physical space or
completion. Live per-attempt admission still applies. External writers
can exhaust disk between checks. No automatic budget extension is allowed.

## Operator procedure

**Future pilot task only.** These commands now export and require
[policy v3](qualification-v3.md). V1 and v2 campaigns cannot resume. Start at the repository root after review,
acceptance, baseline CI and explicit permission. Use a durable external
filesystem with sufficient space for a fresh target and evidence. Keep
this shell and its environment for the entire procedure. The example
uses a new private directory under the operator's home.

```bash
experiment=benches/experiments/exp-002-sharding
evidence=$(mktemp -d "$HOME/ferrite-exp002-pilot.XXXXXXXX")
export CARGO_TARGET_DIR="$evidence/target"
bash "$experiment/reproduce.sh" validate
python3 -B "$experiment/run.py" export-policy --output "$evidence/policy.json"
python3 -B "$experiment/run.py" build-release --output "$evidence/build.json"
```

Review the exported thresholds, build identities, synchronized local
upstream, idle host conditions and output root. Stop on any error. After
explicit approval, identify the responsible operator and inspect the
printed campaign destination before launching.

```bash
read -r -p 'Approving operator ID: ' operator
python3 -B "$experiment/run.py" approve-pilot --operator "$operator" --approve pilot \
  --output-root "$evidence" --build-evidence "$evidence/build.json" \
  --policy "$evidence/policy.json" --output "$evidence/approval.json"
campaign=$(python3 -B -c 'import json,sys; print(json.load(open(sys.argv[1]))["destination"])' "$evidence/approval.json")
```

The next command launches the frozen 14-run pilot. Independent descriptor
verification can consume CPU before the first child. The supervisor fills
its bounded verifier cache before the passive readiness gate. The gate
can deny execution before the first child. Retain the campaign on failure.
The 5/10/5-second phases, 16 server workers and four/eight driver
diagnostics are fixed. The proposed primary remains 5/20/5.

```bash
python3 -B "$experiment/run.py" pilot --authorize-timed pilot \
  --config "$experiment/config/pilot.json" --output-root "$evidence" \
  --authorization "$evidence/approval.json" --policy "$evidence/policy.json" \
  --build-evidence "$evidence/build.json" --server "$CARGO_TARGET_DIR/release/ferrite-kv" \
  --driver "$CARGO_TARGET_DIR/release/examples/exp002"
```

Review sealed results separately. Diagnostics require a complete pilot.
For a sealed failure, skip incomplete diagnostics and retain the decision.
Qualification exits 0 for PASS, 1 for FAIL or INCONCLUSIVE and 2 for
invalid input or publication failure. Never replace an earlier decision.

```bash
bash "$experiment/reproduce.sh" verify "$campaign"
python3 -B "$experiment/analyze.py" validate --campaign "$campaign" --verify-current-executables
python3 -B "$experiment/analyze.py" pilot --campaign "$campaign" --output "$evidence/diagnostics"
python3 -B "$experiment/analyze.py" qualify --campaign "$campaign" --output "$evidence/decision.json"
```

Only when resumption is separately appropriate, provide the same approval,
destination, live source, build environment, binaries and budget.

```bash
python3 -B "$experiment/run.py" resume --campaign "$campaign" --authorize-timed pilot \
  --authorization "$evidence/approval.json" --config "$experiment/config/pilot.json" \
  --expect-evidence-budget-bytes 262144000
```

The existing [replacement rules](../README.md#interruption-suspension-and-authorization)
still require both `--replace-group GROUP` and `--reason TEXT` after an
active resource-invalid attempt. Keep every attempt and decision.
Re-evaluation after a changed seal needs a new decision path. Changed
workers, durations, thresholds, budget, or other plan inputs require a
new reviewed version, distinct identities and fresh authorization before
collecting data. No command here approves a primary experiment.
