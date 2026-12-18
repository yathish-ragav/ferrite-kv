# M2 Functional Engineering Acceptance

## Baseline

- Revision: 0e6d5e2806be757d7288cc1ae6f7df31086f86d7
- Experimental branch: m2/command-storage
- Development successor: m3/concurrency-ttl

## Disposition

M2 is accepted as the functional engineering baseline.
EXP-002 remains an outstanding research obligation.

This acceptance does not qualify the experimental host,
authorize the primary campaign, establish a performance
ranking, or constitute a production release.

## Implemented foundation

- Bounded, binary-safe RESP2 protocol.
- Ordered TCP pipelining and controlled connection lifecycle.
- Seven supported commands.
- Concurrent fixed-shard storage.
- Canonical multi-shard lock ordering.
- Atomic command mutation and accounting.
- Global entry and logical payload admission limits.
- Cancellation and shutdown behavior.

The existing architecture and decisions in ADR-001 through
ADR-005 remain applicable within their documented scope.

## Verification evidence

Previously accepted validation includes 192 Rust tests,
14 Python differential tests and 201 EXP-002 Python tests.

These are 407 unique tests, not repeated execution counts.
The accepted revision's GitHub push CI completed successfully.

This documentation checkpoint does not claim that those
suites were rerun or that finite tests prove correctness.

## Outstanding obligations

EXP-002 historical qualification remains FAIL.

The measurement-window, thermal-throttling and cooldown
failures remain unresolved. Preserve the original pilot,
its authorization, policy, artifacts and decision.

ENG-015 and ENG-016 remain accepted implementation increments.
Neither establishes sustained workload feasibility.

Primary execution and public primary reporting remain disabled.

ENG-001 remains open. Durable mutation ordering, admission,
allocation failure and cancellation must be resolved before
AOF integration.

## Progression decision

TTL development does not depend on a qualified sharding
performance ranking. It does depend on preserving command
semantics, atomicity, accounting and concurrency invariants.

Development may proceed separately from the frozen EXP-002
baseline. The research obligation remains tracked through
the performance and release milestones.

M3 begins with an expiration architecture contract covering
clock behavior, command semantics, accounting, concurrency,
bounded cleanup and future persistence compatibility.

No TTL implementation is accepted by this record.
