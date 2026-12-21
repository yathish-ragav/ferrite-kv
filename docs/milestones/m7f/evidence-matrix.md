# M7F R14–R16 evidence matrix

The [exact test inventory](test-inventory.tsv) resolves every M7F test suffix
below to its full Rust target and name. The focused regressions run under the
ordinary parallel test harness on GNU/Linux with real IPv4 loopback and an
isolated trusted ext4 directory for file-owner fixtures. All 21 M7F tests
passed on the reviewed source. The retained M5 metadata golden integration
test also passed. Full-suite and release verification passed in
[CI #75](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50896072576).

| Row | Tests and configuration | Exact oracle and outcome |
| --- | --- | --- |
| R14 | `m7f_memory_schema_golden_and_budgets`, `m7f_aof_schema_golden_extrema_and_unknown_values`, `m7f_saturating_parallel_counters_and_lifetime_guard` | PASS. Independent 73-field ordered RESP2 bodies, memory unavailable values, persistent format/policy values, maximum decimal width, unknown recovered sequence, concurrent counter saturation, sticky flags and lifecycle failure, once-only dropped lifetime, independent instance reset. |
| R14 | `m7f_poll_accept_errors_setup_and_handler_panic`, `m7f_unpolled_cancellation_and_shutdown_win_without_mutation` | PASS. Two injected errors at the observable accept-result boundary, one real registered socket rejected by endpoint validation, one observed panic and cancelled lifetime in a separate one-permit runtime, one capacity wait, and exact accepted/closed/active identities. Cutoff wins before a ready frame, dropped accepted obligation closes once. |
| R14 | `m7f_transport_close_reasons_and_partial_write`, `m7f_auth_budget_and_encode_close_are_distinct`, `m7f_slow_and_disconnected_scrapes_use_existing_write_outcomes` | PASS. Controlled Tokio time, idle and incomplete frame deadline, malformed complete header, EOF with tail, login tie, partial terminal reply timeout, failed repeat AUTH and successful repeat AUTH, disabled AUTH arity denial, encoder failure on oversized library value, blocked/disconnected scrape. Check frame, denial, login, result, response and mutually exclusive close deltas. |
| R14 | `m7f_storage_committed_pressure_expiry_and_rejections`, `m7f_cancelled_ordinary_admission_releases_lifetime_without_result` | PASS. One shard, sampled LRU and noeviction. Exact live victim, expired victim, equality, duplicate DEL, coalesced clock consumption, maintenance inspected/removed, resident entry/payload/charge and typed storage rejection. Failed reservation leaves planned victims intact; cancelled lock wait has one start and zero results or mutations. |
| R14 | `m7f_aof_recovery_append_apply_barrier_and_wire_isolation` | PASS. Formats 1 and 2 × always/everysec/never. Initialization and recovery covering barriers, append before apply checkpoint, accepted prefix/marker and dirty identity, close and reopened baseline. Replayed count 1, live append/expiry/eviction counters reset, exact value survives, unchanged pair during collection. |
| R14 | `m7f_aof_fault_boundaries_do_not_invent_accept_apply_or_sync`, `m7f_persistent_committed_expiry_eviction_rejection_and_partial_composite` | PASS. Format 1 always faults at Append, Apply, Applied and AofSync with distinct counters/sequence/charge; format 1 never partial write changes physical extent only. Format 2 never committed eviction and expired victim, typed payload rejection, maintenance actual visits, forced partial composite application with no victim-only publication. Reopen valid complete prefixes; no repair attempted. |
| R14 | `m7f_full_fifo_scrape_abandonment_and_healthy_drain`, `m7f_fatal_disposal_and_pre_handoff_cancellation`, `m7f_supervised_owner_barrier_failure_discards_unstarted_turns` | PASS. Actual 16-slot FIFO with one executing and 15 pending, abandoned typed rejection, one retained read, pre-handoff cancellation, healthy drain and lost replies. Fatal transition sticky, pending disposal, owner sync refusal after append/apply, no returned ordinary success, permits restored and surviving candidate recovered. |
| R15 | `m7f_bound_selector_authorization_legacy_bytes_and_independence`, `m7f_legacy_generic_handler_keeps_reliability_selector_unsupported` | PASS. Real separate memory servers, required and disabled auth, NOAUTH before login, failed login, mixed-case selector, arity and wildcard errors, sentinel search, exact bare INFO, independent frame/result/resident activity, static formatting failure and continuing same socket, QUIT and shutdown. Legacy generic entry rejects selector. |
| R15 | Retained `authentication::metadata_golden_replies_and_rejections_in_every_mode_and_backend` | PASS. Eight executable configurations (memory and each AOF policy × disabled/required auth). Existing byte-exact INFO, COMMAND and CONFIG replies, unsupported selectors, privacy, ordering and owner effects. Existing assertions retained. |
| R15/R16 | `m7f_aof_schema_golden_extrema_and_unknown_values`, `m7f_memory_schema_golden_and_budgets`, `m7f_reliability_scratch_and_reused_output_bound` | PASS. Independent RESP2 golden extrema, compile-time fixed names/body bound, instance and lifetime/timing size assertions, encoder work instrumentation measures peak scratch and output growth for initial capacities 0 through 2 MiB with maximum body allowance under 32 KiB. |
| R16 | `m7f_scrape_does_not_wait_for_store_locks_or_read_clock`, `m7f_full_fifo_scrape_abandonment_and_healthy_drain` | PASS. Real TCP INFO and QUIT while shard/accounting locks are held, exact recency and clock-read equality. Real TCP selector during a blocked owner append, full FIFO and independently held queue mutex, unchanged AOF bytes and marker; no ordinary handoff for metadata. |
| R16 | `m7f_collection_has_no_diagnostic_sink_dependency`, `m7f_slow_and_disconnected_scrapes_use_existing_write_outcomes`, `m7f_bound_selector_authorization_legacy_bytes_and_independence` | PASS. Injected broken tracing writer, no scrape sink calls; formatting failure static reply; partial/failed writes do not count completed writes; healthy shutdown remains responsive. |

## Coverage boundaries

The state-size assertions cover the metrics instance (including Arc overhead),
added lifetime/timing and FIFO result state, and covering-barrier observation.
The encoder test measures buffer capacities using the retained private encoder
work hooks. Whole-process allocator/RSS and throughput overhead remain outside
this local verification. Timing fields use monotonic elapsed time truncated per
observation; scheduler-dependent absolute durations and independent interleaved
snapshots have no cross-field equality oracle. Persistent fault tests exercise
small controlled records and one partial composite; the existing exhaustive
crash/repair and common 36-tuple matrices are retained for independent CI and
M7G, respectively. Native non-GNU/Linux execution and full offline corruption
campaigns were not repeated. Historical observations and EXP-002 status remain
as recorded in the accepted milestones.
