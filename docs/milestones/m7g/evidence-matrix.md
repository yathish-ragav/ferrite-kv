# M7G R2–R17 evidence reconciliation

Entry revision `6a6d7eeecd088cd555bc7399cfb8735de1b8b308` on `m7/reliability`,
with accepted exact-head CI #76 (`50899195270`, 473 default tests). Source
revisions and historical outcomes below identify their actual acceptance
records. The M7G working tree contains five additional tests and test-only
fixture changes. The complete ordinary-parallel suite and release compile
for the reviewed M7G revision remain independent-CI requirements. The local
focused run exercised only the new R17 cases.

## Retained reliability evidence

| Row | Accepted tests, configurations and independent oracle | Disposition for M7G |
| --- | --- | --- |
| R2 | M7B `synthetic_control_protocol_and_cleanup`, `control_caps_and_cleanup_failure_are_reported`, `runtime_exit_wait_drains_diagnostics_before_returning`, `fixture_lease_survives_parent_drop_and_preserves_failed_cleanup` group. Synthetic children check message identity, fragmentation, malformed/duplicate/missing/oversized messages, premature EOF, explicit exit, concurrent bounded captures, timeouts, ACK and verified kill/reap. The final supported-host group passed. | Reuse [M7B](../M7B-REVIEW.md), accepted at `12656b4`, CI #70. The R17 executable rejection tests reuse `TestServer` with bounded stdout/stderr capture and checked exit/drain. The common scenario uses actual loopback and the existing supervised-owner readiness/cutoff and join infrastructure, with a bounded transcript and checked fixture disposal. |
| R3 | `inherited_lock_real_child_retention_and_death`, `inherited_lock_overlap_with_crash_child`, `lock_snapshot_caps_reads_and_matches_device_and_inode`, seven retained M6F ownership tests. Both formats, foreign PID/descriptor retention, live-owner exclusion and immediate acquire after checked disposal, genuine death with retained description requiring Busy until release. Exact inode/device/FD and prefix/reopen oracles. M7B supported host 20/20 ordinary-parallel focused ownership invocations. | Reuse M7B and [M6F](../M6-ACCEPTANCE.md). R17 checked close/reopen verifies normal ownership release across all 30 persistent tuples. Historical Busy schedule remains unresolved. |
| R4 | Original `composite_tcp_crash_checkpoints_and_independent_suffix_loss`, `tcp_crash_boundaries_replay_only_complete_mutations`, `readiness_timeout_captures_blocked_recovery_barrier_before_cancellation`, typed phase control and five-second deadlines, actual SIGKILL and exact reply/prefix oracles. M7B supported host 20/20 crash-group invocations, 3/3 complete normal-concurrent 421-test suites. | Reuse M7B and M7D R9. Historical WouldBlock and subsequent readiness observations remain unresolved. |
| R5 | M7C `decoder_golden_and_limit_edges` and `generated_decoder_v1` group: 10,000 bounded generated streams, 5,000 normal and 5,000 pending, seed `0x9e3779b97f4a7c15`. Independent stateless slice parser, exact consumed prefix/suffix, complete/incomplete/terminal, bounded work and retained capacity. Golden boundary and competing-error regression. | Reuse [M7C deterministic review](../M7C-REVIEW.md), independently accepted R5/R6, deterministic checkpoint `21b36df`, CI #71, 430 tests. New common transcript tests binary/framing, exact ordered bytes and terminal suffix isolation. |
| R6 | M7C `generated_encoder_v1` and `encoder_golden_and_limit_edges`, independent structured encoder model and bounded parser: 10,000 cases, seed `0xd1b54a32d192ed03`, 7,092 accepted and 2,908 rejected, transactional failure/prefix/size/depth/count and work assertions. | Reuse M7C deterministic evidence. M7G literal response bytes provide the integrated wire oracle. |
| R7 | `parser_terminal_suffix_isolates_backends_and_preserves_committed_prefix` covers required auth in memory and formats 1/2 × all policies, coalesced 1025-byte transition, denied and malformed suffixes and exact journal; `terminal_pipeline_and_partial_eof_release_permit_without_later_effects` covers disabled auth; `authenticated_persistent_deadlines_isolate_buffered_mutations_and_release_connections` covers persistent deadlines. `replay_synthetic_corpus_v1` covers the 19 hashed corpus seeds under recorded, coalesced and bytewise schedules. | Deterministic evidence retained plus the 36 new transcripts. **Coverage-guided R7 remains outstanding** and requires separately authorized tooling review, actual campaigns and finding dispositions. No fuzz files touched or activated. |
| R8 | [M7D matrix](../m7d/evidence-matrix.md) `owner_fault_matrix`, `scripted_write_matrix`, `ordinary_preparation_and_noop_matrix`, `m7d_partial_composite_failure_discards_followers`, `recovery_and_repair_fault_matrix`, `repair_revalidation_preserves_source_pairs`. Nine effect/policy tuples (ordinary V1/V2 and V2 composite × always/everysec/never); 63 encode/append/apply/release/covering faults, 36 preparation, nine dirty close, 36 floor, 30 due/drain, 63 write-script scenarios, 90 initialization, 72 recovery, 45 repair-stage and 15 revalidation cases. Exact surviving bytes, independent literal records/CRC, marker/floor, no followers, checked disposal and recovered state/index accounting. | Reuse independently accepted M7D `b72171f`, CI #72. The common matrix adds ordinary healthy and composite healthy effect histories, exact clean/dirty markers and absence of forbidden records. Auth is inapplicable to non-network owner fault injections. `PartialApply` only applies to V2 composite. Never has neither covering mutation nor healthy dirty-close barrier; everysec due/final barrier and always per-mutation barrier are policy-specific. Initialization/recovery/floor/repair remain applicable under all policies. |
| R9 | `m7d_tcp_crash_matrix`: 294 verified process kills, 222 TCP mutation/drain cases and 72 recovery-before-ready cases across V1 ordinary/V2 ordinary/V2 composite × all policies × disabled/required auth. Reached target before/partial (37 bytes)/full append, apply/applied, partial composite apply, release, before-write, partial reply (two bytes), delivered, close, policy-specific and recovery checkpoints. Exact SIGKILL and observed reply prefix, original pair preserved, independent record/marker and two reopen oracles. | Reuse accepted M7D; no process-crash campaign rerun locally. Recovery checkpoints precede listener availability. Process death evidence retains OS page-cache limitations. |
| R10 | `offline_damage_and_restart_matrix`, `repair_revalidation_preserves_source_pairs`, `m6d_semantic_replay_model_changes_topology_policy_and_limits`, `m6d_replay_rejects_invalid_victims_incomplete_tail_and_restart_failures`, `renewal_at_equality_survives_restart_between_deadlines_and_rollback`: nine history configurations, independent copies, six below-marker refusals and 21 admissible prefix cases each reopened twice at four topology/time/policy tuples; CRC, malformed, incomplete, sequence, time, format, victim, marker/floor and repair refusal. Physical resident, TTL-link, index and wide accounting checks. | Reuse M7D and M6 evidence. New 30 persistent histories reopen twice (60 checked reopens) at D=3001 and D+1=3002 with independent exact marker and state. New executable mismatch cases preserve file identities, contents and stale temporary file before readiness. |
| R11 | [M7E matrix](../m7e/evidence-matrix.md) `observed_shutdown_prevents_preflight_submission`, `preflight_shutdown_wins_when_load_finishes_during_poll`, `observed_shutdown_prevents_owner_creation_and_bind`, `signal_during_recovery_wins_over_simultaneous_readiness`, `recovery_cutoff_prevents_publication_and_reopens_exact_state`, `actual_endpoint_failure_after_recovery_joins_owner_and_preserves_pair`. Real endpoints, stop/cutoff, checked pair/lock recovery and no file/bind effects on rejected settings; M7D recovery-stage coverage supplements V1 lifecycle gates. | Reuse accepted M7E, CI #73/#74. M7G adds 20 invalid initialization configurations, 12 seeded pair configurations each with two rejected reopen settings, preserved inode/bytes and subsequent successful real TCP reopen. |
| R12 | M7E `listener_failure_stops_sessions_but_drains_healthy_owner`, `handler_panic_is_observed_while_accept_waits_and_stops_other_sessions`; retained `full_queue_counts_executing_turn_and_drains_abandoned_work_in_order`, `reserved_permit_cannot_cross_cutoff_and_lost_reply_sender_is_fatal`, `paused_mutation_excludes_followers_and_preserves_admission_order_on_drain`, `composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies`, `tcp_shutdown_during_del_and_both_set_accounting_waits`, `tcp_shutdown_cancels_queued_expire_after_committed_prefix`. Controlled gates, exact ordered effects, cancellation and all returned permits, checked final barrier, no queued late mutation. | Reuse M7E and preceding tests. M7G verifies two session closures, surviving peer, checked listener and owner join with all 16 FIFO permits returned. |
| R13 | M7E `unexpected_maintenance_exit_or_panic_stops_bound_listener_and_sessions`, `invalid_listener_is_immediately_fatal_after_transient_pressure`, `accept_error_budget_backs_off_and_resets_after_real_accept`, `unexpected_fifo_semaphore_closure_fails_service`, `late_owner_completion_cannot_erase_expired_watchdog_or_drain_deadline`, retained `stalled_recovery_and_drain_force_process_failure_without_detaching`, `composite_stalled_barrier_watchdog_terminates_and_recovery_is_atomic`. Injected actual poll results, observed task joins, real child nonzero exit, exact watchdog and drain boundary, no replacement owner. | Reuse M7E; local readiness observations are preserved, and independent-host CI is the accepted functional evidence. No M7B or M7E repeated investigations. |
| R14 | [M7F matrix](../m7f/evidence-matrix.md) exact schema/extrema and saturation, memory storage pressure, transport/auth close outcomes, queue handoff/completion/fatal abandonment, both formats × all policies for recovery, append, apply, marker, and independently injected faults. `m7f_storage_committed_pressure_expiry_and_rejections`, `m7f_aof_recovery_append_apply_barrier_and_wire_isolation`, `m7f_aof_fault_boundaries_do_not_invent_accept_apply_or_sync`, `m7f_full_fifo_scrape_abandonment_and_healthy_drain`. | Reuse independently accepted M7F R14 (CI #75, then supplied entry #76). New transcripts count frames, completed responses, ordinary results/rejections, auth/denial, protocol/QUIT close events, storage physical bytes/charge and removals; persistent queue/barrier/sequence metrics reconcile at stop and replay metrics after each reopen. |
| R15 | `m7f_bound_selector_authorization_legacy_bytes_and_independence`, `m7f_legacy_generic_handler_keeps_reliability_selector_unsupported`, `metadata_golden_replies_and_rejections_in_every_mode_and_backend`, `m7f_reliability_scratch_and_reused_output_bound`. Required/disabled auth, exact legacy and explicit INFO reply, signature and size/privacy checks, 8 executable mode/backend tuples, bounded encoder work. | Reuse accepted M7F. Every required-auth common tuple verifies metadata NOAUTH and later authorized operations on the same socket. |
| R16 | `m7f_scrape_does_not_wait_for_store_locks_or_read_clock`, `m7f_full_fifo_scrape_abandonment_and_healthy_drain`, `m7f_collection_has_no_diagnostic_sink_dependency`, `m7f_slow_and_disconnected_scrapes_use_existing_write_outcomes`. Held locks, blocked owner/full FIFO, broken sink, cancelled/slow write, static formatting failure, recency/clock and journal/marker unchanged. | Reuse accepted M7F. No metrics definitions, production collection paths or lock ordering changed. |
| R17 | New exact 36-configuration ledger and invalid-startup fixture, plus retained contention, changed-routing, invalid security/exposure, Redis comparison and client fixtures described below. | Local focused validation PASS (five tests, 36 common scenarios, 44 rejected configurations, 60 common-scenario reopen operations). Independent review, full ordinary-parallel candidate tests, release build and exact-revision CI outstanding. |

The test-name suffixes resolve in the [entry inventory](previous-test-inventory.tsv)
and [candidate inventory](test-inventory.tsv). The milestone matrices provide
individual stage tables and the original evidence identities. Accepted results
are reused at their historical revisions with the full original assertions
present in this patch.

## R17 common scenario: exact oracles and coverage

[Configuration ledger](configuration-coverage.tsv) enumerates every observed
PASS case in `focused-final.log`. Each tuple uses a fresh one-shard service on
IPv4 loopback. Storage limits are three physical entries and 32 payload bytes.
Finite configurations have a 520-byte approximate ceiling. `R/P/V/A` is
physical entries, physical key-plus-value bytes, volatile entries and charge
bytes (`P + 256R`). `na` indicates an inapplicable AOF/reopen value. Disabled
approximate ceilings still enforce the physical entry and payload limits.

- Keys `a\0`, `b\xff`, `c\r`, `d\n`, `p\0` and value `\0\xff` are fixed
  synthetic bytes. The scratch value contains thirty NUL bytes for exactly
  32 payload bytes with its key. The transcript rejects an oversized SET,
  accepts and duplicate-deletes scratch, checks an empty value, overwrites
  it with a binary value, and reaches exactly 520 charge bytes for two
  residents. Literal RESP2 replies verify PING, ECHO, SET, GET, EXPIRE, TTL,
  EXISTS with duplicated arguments, duplicate live DEL, DBSIZE and QUIT.
  A recoverable invalid GET precedes a valid ECHO. Required auth pipelines
  denied mutation and metadata, failed AUTH, valid AUTH and the ordinary
  request; the peer logs in independently. A PING followed by a complete
  malformed frame and valid forbidden overwrite yields only PONG and the
  static protocol error before EOF. The other connection remains usable and
  proves the overwrite and denied/oversized keys are absent. TCP can coalesce
  the first split write; deterministic decoder fragmentation is retained in R5/R7.
- Controlled wall clock samples 1000, 2000 (deadline equality) and 2001.
  B receives a deadline of 2000 and stays visible with TTL 0 at equality.
  A and B are pressure candidates. The sampled mode uses the fixed existing
  draw script `[0, u64::MAX, 3, 3, 1]` and both candidates are visited in each
  round. B is newest by explicit TTL/GET/EXISTS. At equality SET C removes
  exactly live A. After equality SET D removes exactly expired B. The
  sampler has four committed draws and eight total draws after the two
  admission checks per SET. Noeviction with finite ceiling rejects both
  pressure SETs. Unbounded noeviction accepts C, reaches three physical
  residents and rejects D at the entry limit even after B's expiration.
  Duplicate DEL B returns zero and physically removes it if still resident.
  Duplicate DEL A returns one if present. A later SET D succeeds in both
  noeviction cases. EXPIRE D assigns deadline 3001. Final finite map is
  `{D: (binary,3001)}`. Sampled and unbounded maps additionally contain
  permanent C. The shared storage test reuses the ring/accounting oracle.
  Persistent tests observe the actual owner at the existing checked close
  boundary through a test-only one-shot snapshot. The same independent
  exclusive oracle verifies routing, exact resident map and absolute
  deadlines, local/global R/P/V/A, index bijection and TTL ring links.
- The persistent fixture uses real files, normal supervised owner/FIFO,
  policy-aware listener and checked close. The existing wall-clock and
  thread-local monotonic controls isolate scheduled maintenance and everysec
  due work from the scripted transcript. Everysec therefore exercises its
  healthy dirty-drain covering barrier; due work and faults are covered by
  R8/R9. The bitwise CRC-32C and literal canonical record construction reused
  from M7D derive all header fields, sequence, predecessor, payload bytes and
  trailer. Initial records at 1000 are SET scratch, DEL scratch, SET A,
  SET B empty, SET B binary and PEXPIREAT B 2000. Unbounded appends SET C
  at 2000 and DEL A at 2001. Finite appends DEL A at 2001. Sampled appends
  EVICTSET A C at 2000; expired B is omitted from the 2001 SET D record.
  Every tuple ends with SET D and PEXPIREAT D 3001 at 2001. Exact AOF byte
  equality rules out denied mutations, rejected pressure effects, duplicate
  victims, suffix overwrite and no-op DEL records. Metadata comparisons
  independently construct magic, database ID, floor, sequence, extent,
  prefix CRC and metadata CRC before drain, after close, and after each
  reopen. Covered sequence is all records for always, zero before and all
  after dirty drain for everysec, zero before and after close for never.
  Reopen at 3001 covers all records and retains D at equality; reopen at
  3002 covers all records and drops D. Each reopen has fresh metrics and
  leaves AOF bytes unchanged. The existing changed-routing cases below
  supplement the one-shard common scenario.
- At quiescence, transcript-defined event counts compare directly to the
  instance metrics. Failed AUTH contributes authorization denial; persistent
  PING/ECHO contribute ordinary results and bypass FIFO. Accepted and closed
  sessions are two, active is zero, one protocol close and one QUIT close.
  Required mode has two successful logins, one failed login and three gate
  denials. There is one protocol and one command validation error, one payload
  rejection, and policy-dependent pressure rejection/removal counts. All
  started ordinary requests return results. Persistent FIFO handoff and
  completion equal ordinary requests minus two PING and one ECHO, with
  zero cancellation/loss/discard, no pending/executing turns and 16 restored
  permits. Marker metrics and AOF appends match the independent sequence and
  extent; exact barrier counts are two initial barriers plus N always
  barriers, one everysec final barrier, or zero never mutation/drain
  barriers. Reopen has one recovery barrier and N replayed records, zero
  live appends/evictions/expired-removal counters and the reconstructed resident
  accounting. Elapsed timing fields retain their independent M7F observation
  semantics. Shared service stopped phase and persistent owner stopped phase
  are checked. Full executable supervision and wire metric schema remain
  covered by R11–R16.

## Invalid configurations, routing and interoperability

| Boundary | Exact configuration and independent oracle | Evidence |
| --- | --- | --- |
| Missing sampled-LRU ceiling | Memory and V1/V2 × always/everysec/never (7 backends) × both auth modes, 14 cases. Also V1 with finite sampled-LRU ceiling, three policies × both auth modes, six cases. Child exit 1, exact static invalid-memory diagnostic, no readiness/bind, empty private current directory and AOF directory when configured. | `m7g_invalid_sampled_lru_preflight_has_no_side_effects`, 20 PASS. Existing `memory_overrides_validate_canonical_values_and_combinations` and `persistent_memory_requires_explicit_format_two_for_eviction` retain broader grammar. |
| Invalid reopen | Actual/wrong format 1/2 and 2/1 × all three policies × both auth modes (12 real pairs). Seed a binary key, clean stop, install a synthetic stale metadata temporary file. For each pair, reject missing-ceiling sampled-LRU with correct format and mismatched format with noeviction. Check exit 1, static error class, no bind/ready, exact file names, device/inode and bytes including stale file. Reopen correctly, verify binary value and clean shutdown, stale file removed, private directory disposed. | `m7g_reopen_configuration_rejections_preserve_pair_before_readiness`, 12 PASS pairs/24 rejected starts. Existing direct `format_selection_never_modifies_mismatched_pair_or_stale_temp` additionally checks repair and original preservation. |
| Other preflight and endpoint failures | Invalid security and memory settings, security-error precedence, invalid binding and explicit external-policy eligibility, occupied port, invalid shard and bind grammar. Existing `invalid_security_has_no_persistent_startup_effects`, `invalid_memory_startup_has_no_file_effects_and_security_errors_win`, `invalid_exposure_preflight_on_every_backend_has_no_file_or_bind_effects`, `invalid_settings_missing_pair_and_corrupt_replay_never_bind` assert absence of bind and forbidden file changes. `actual_endpoint_failure_after_recovery_joins_owner_and_preserves_pair` checks both endpoint stages. Accepted security records include IPv6 loopback and restricted external policy. | M5/M6, R11 and current accepted entry suite. External deployment qualification remains separate. |
| Shared contention: 3/16/64 | `routed_intersections_with_collocated_keys_and_competing_set` runs barrier-synchronized competing DEL/SET/EXISTS/DBSIZE with overlapping and distinct routed keys and multiplicities 1,2,4,8. Independent bounded linearizability checker uses observed invocation/return histories and map, and checks resident/payload accounting. `m6d_distinct_shard_competition_changes_final_plan_and_cancellation` controls final admission/cancellation with held locks. | Retained M2/M6 tests, exact names in 473-test accepted entry. |
| Persistent contention and changed restart routing: 3/16/64 | `paused_mutation_excludes_followers_and_preserves_admission_order_on_drain` runs 1/3/16/64 shards × before-append/before-apply/after-apply gates; followers excluded until committed queue drain. `offline_damage_and_restart_matrix` reopens accepted prefixes twice at `(1,D-1,always)`, `(3,D,everysec)`, `(16,D+1,never)`, `(64,rollback,never)` with changed policy/ceiling, across V1 ordinary/V2 ordinary/V2 composite × all three source policies. `m6d_semantic_replay_model_changes_topology_policy_and_limits` independently checks historical explicit victims, reset recency/index and topology/policy/limit variations. | Accepted R8–R10 and R12, M6. No local repetition. |
| All 64 shard budget counts | `m6_budget_wide_arithmetic_and_remainder_at_all_topologies`, `m6_elastic_admission_and_disabled_index_at_every_shard_count`, `m6d_local_pressure_and_empty_shard_starvation_all_topologies` use independently checked wide arithmetic, nominal/effective admission and per-shard pressure. | Retained M6 default tests. |
| Redis 6.0.16 ordinary correctness | Accepted M6F corrected release, Ubuntu amd64 `5:6.0.16-1ubuntu1.2`, build `d6ed09173b889769`, server SHA-256 `863e4221e24830415c0e1d052a254e0bdb57a61425d9dcbd5f1b71997dfecd1a`. Noeviction, no approximate ceiling. M2 nine campaigns (memory three, V1/V2 × all policies), each 3164 A / 10 B / 2 C / 0 D/E, seeds 16/1601/1602, independent dictionary and RESP parser, final sizes 18/10/7. M3 seven campaigns (memory, V1/V2 × policies), each 50 A / 5 B / 7 T / 0 D/E; each server's independent monotonic TTL bracket, intentional differences retained. Clean child exits and persistent adapter marker checks. | [M6F accepted comparison](../M6-ACCEPTANCE.md#original-redis-6016-correctness-and-client-fixtures), [runner](../../../tests/differential/README.md). The differential sources are identical to M6 functional tag and entry HEAD. Preserve fixtures and accepted reports. No candidate release build or comparison rerun locally under the focused-regression authorization. |
| Redis client compatibility | `redis_authentication.py` and accepted M6F evidence: pinned CLI SHA-256 `3577d41f5de7ff2dfd10431c365b920d4a445b34133cfd89f810f3387f7e9542`, Redis auth disabled/required and FerriteKV memory/V1 × all policies × disabled/required (10 configurations total). Actual redis-cli PING/reconnect, failed reauthentication, help, INFO/CONFIG, QUIT and source-derived AUTH-prefixed client workload sockets. Independent exact bytes, stderr and redaction plus clean child exits. | M5 and M6 accepted evidence, unchanged runners. No measured workload, Redis sampled-LRU comparison or new interoperability claim. |

## Residual observations and review gates

M6F ownership Busy and crash-reader WouldBlock historical schedules remain
unresolved. M7B's owner-readiness failures in
`composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies`
and `paused_mutation_excludes_followers_and_preserves_admission_order_on_drain`,
and the child-readiness failure at the metadata-sync checkpoint in V1 Never
`tcp_crash_boundaries_replay_only_complete_mutations` remain in their original
records. M7E's V1 Never Release case 75 readiness timeout with last observed
`MetadataSync`, subsequent local comparative readiness observations around
AOF, lock-directory and metadata synchronization, and the invalid initial
comparative artifact selection remain preserved. No causal inference follows
from the new focused run. The historical records and private evidence remain
unchanged, including unsuccessful runs. Independently accepted functional
increments retain their scope. Exact historical mechanisms or independent
acceptance of residual uncertainty must be disposed of explicitly for
integrated M7.

The 36 common tuples and new invalid cases are locally verified on GNU/Linux
ext4. Candidate full ordinary-parallel default tests, locked release build,
revision-specific green CI, independent R17 review and dispositions above
remain pending. Accepted Redis comparison/client fixtures are retained with
historical provenance and require any candidate-specific rerun to be performed
under independent verification. M7C coverage-guided execution and acceptance
remain separate, outstanding gates. No device power-loss, external deployment,
performance, release readiness or EXP-002 qualification follows from these tests.


## Independent CI disposition

[CI #77](https://github.com/yathish-ragav/ferrite-kv/actions/runs/50908700254) passed all 478 default tests, including the five new
integrated regressions, on the exact reviewed candidate. The locked
release build also passed. Deterministic M7G verification is accepted;
the separate remaining M7 acceptance requirements are unchanged.
