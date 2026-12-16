# ENG-015 thermal counter evaluation

The [v1 decision rules](qualification-v1.md#decision-rules), thresholds,
storage limits, evidence format and [operator procedure](qualification-v1.md#operator-procedure)
continue to apply with the thermal evidence extension, reduction and
identities below.

## Version selection

| Use | Exact policy schema | Evaluator | Decision schema |
| --- | --- | --- | --- |
| Historical replay | `exp002-qualification-policy-v1` | `exp002-evaluator-v1` | `exp002-pilot-decision-v1` |
| Historical replay | `exp002-qualification-policy-v2` | `exp002-evaluator-v2` | `exp002-pilot-decision-v2` |

The policy changes only its schema and evaluator. Its canonical SHA-256 is
`7af7ab77de99eca25598354deb12da9ba0af7920d9d4cca4e7f66bac1636ef07`.
The v1 approval envelope already binds the full policy through
`policy_sha256`. The session seals bind the build, approval and policy.
Replay checks the entire policy and approval before reducing samples.
There is no evaluator override. Mixed or unknown identities are invalid.
Only [v3](qualification-v3.md) can start or resume a pilot or support a new primary approval
request. Validation requires exact equality with the recomputed decision.
Synthetic evidence remains ineligible. Primary execution and public
primary reporting remain disabled.

V1 skipped the entire comparison on a changed path set or unreadable value.
After a reset it could detect an increase while reporting `max_delta` of
zero because that field measured only change from the original baseline.
Historical replay preserves both behaviors and the original decision bytes.

### Read-only regression for the first genuine pilot

From the experiment directory, set `CAMPAIGN` to the retained campaign
directory. This check requires its original sibling `decision.json`.
It runs outside the synthetic unit suite and writes no decision.

```sh
python3 -B - "$CAMPAIGN" <<'REPLAY'
from pathlib import Path
import sys
from analysis.evidence import load
from analysis.qualification import evaluate
from supervisor.configuration import canonical, identity, require

campaign = Path(sys.argv[1]).resolve(strict=True)
result = evaluate(load(campaign))
require(canonical(result) == (campaign.parent / "decision.json").read_bytes(), "decision changed")
require(identity(result) == "bde3c619ecdaa8d7ae08f0abb75fd6a437b8edd51e941249c063959a519a29b9",
        "unexpected historical decision")
require(result["status"] == "FAIL", "unexpected historical outcome")
REPLAY
```

## V2 thermal criterion

The [discovery state](results-v1.md#pilot-throttle-counter-discovery)
distinguishes an exhausted search from a capped or interrupted search.
A 64-entry map alone cannot distinguish exactly 64 paths from a subset
of 65. This field is required under the unreleased v2 policy and absent
under v1. Only the sealed policy selects the grammar. No historical
observation is assigned an inferred discovery state.

Freeze the exact observed paths in the host counter map, including
unreadable entries. A truncated or unknown baseline supplies comparison
references but cannot establish a complete expected set. Either state at
any later sample also makes evidence permanently incomplete. Compare all
readable paths even then. An independently established increase still
fails. Otherwise incomplete discovery yields INCONCLUSIVE, including
when later scans are complete and all retained values are unchanged.

Process the baseline followed by every retained attempt's samples
in replay order. A readable value has 1–20 ASCII decimal digits. An empty
or unavailable baseline cannot qualify. A missing, extra or unreadable
path, a decrease, or an attempt without samples makes availability
permanently incomplete. Structural evidence violations still reject replay.

Compare each readable value to the last readable value at that exact
path. This includes paths first seen later, which can establish a failure
but never replace expected paths. Any positive difference permanently
fails the criterion. A decrease records a reset and the lower reading
becomes the next reference. The original baseline stays fixed.
Missing or unreadable values break adjacency for that path and leave its
last readable reference intact. An empty attempt breaks all adjacency.
Equal endpoints across a gap cannot establish stability. Unequal endpoints
show a net change without revealing when or how the counter changed.

FAIL dominates INCONCLUSIVE, which dominates PASS. A known increase and
incomplete availability can coexist. PASS requires complete observations
with no increase or reset. Adjacency concerns successive recorded counter
maps, including across attempt boundaries. The separate coverage criterion
still checks elapsed times. Sampling cannot rule out hidden changes.

## Decision diagnostics

Only the thermal criterion's observation object and explanation change.
Each maximum takes the largest positive difference across paths, with
zero for comparable pairs showing no positive difference and JSON null
when no pair exists in that category.

| Field | Comparison or count |
| --- | --- |
| `max_baseline_delta` | Readable sample minus the original readable host value at that path, even after a gap or reset. |
| `max_adjacent_increase` | Readable values in successive maps at the same path. |
| `max_gap_increase` | Last readable endpoint to next readable endpoint across missing observations. |
| `resets` | Observed same-path decreases, including across gaps. |
| `missing_paths` | Expected paths absent per sample, including every expected path for an unavailable map. |
| `unexpected_paths` | Paths outside the original set per sample. |
| `unreadable_paths` | Present entries without a readable value, including at baseline. |
| `unavailable_maps` | Empty or unavailable maps, including at baseline. |
| `truncated_maps` | Maps with confirmed overflow, including at baseline. |
| `unknown_maps` | Maps with indeterminate discovery, including at baseline. |

Per-run pilot diagnostics also summarize recorded sample states in
`throttle_discovery_counts`, excluding the separate host baseline.
Counts start at zero and count observed occurrences. They can overlap.
An empty attempt contributes no map. Exact paths remain in sealed evidence.
The decision retains fixed-size aggregates. For 7 → 2 → 4, the baseline
maximum is zero, the adjacent maximum is two and one reset is observed.
The result is FAIL. Package counters exposed on several CPUs are never
summed. Differences cannot quantify independent incidents, throttle
duration or performance loss.
