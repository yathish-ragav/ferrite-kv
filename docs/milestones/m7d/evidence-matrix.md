# R8–R10 deterministic verification matrix

Base revision `21b36df1dcd7a752878af7116843afb5450caa92`.
The case identifiers below are the Rust test names plus the parameters in their
nested case tables. The three effect configurations are ordinary format 1,
ordinary format 2, and format 2 with sampled-LRU eviction. Each runs with
`always`, `everysec` and `never` wherever applicable. Authentication is
inapplicable to direct file-owner tests. Tests use private real ext4 fixtures.
The exact Rust inventory is [test-inventory.tsv](test-inventory.tsv).

| Requirement and case table | Retained evidence | Added cases and oracle | Focused evidence |
| --- | --- | --- | --- |
| R8 `owner_fault_matrix` | `exact_apply_and_publication_order_and_fatal_boundaries`, `composite_partial_zero_uncertain_and_failed_barrier_stop_owner`, `never_floor_publication_failure_precedes_composite_append`, `policies_schedule_first_dirty_deadline_and_drain_exactly` | 63 encode/append/apply/applied/release and applicable covering-barrier faults, including v2 partial apply. 36 preparation failures, nine dirty close failures, 36 pre-append floor-publication failures, 30 everysec due/drain barrier failures. Assert consumed stage, exact surviving bytes, marker and floor, stopped owner, checked disposal, recovered state and indexes. | `focused-m7d-final.log`, pass |
| R8 `scripted_write_matrix` | `append_short_counts_interruption_zero_disk_errors_and_lost_completion`, `composite_partial_zero_uncertain_and_failed_barrier_stop_owner` | 63 scenarios (seven script variants across nine configurations). Short/EINTR continuation, zero progress, EIO, ENOSPC, EDQUOT, 37-byte partial write and uncertain completed write. Assert script consumed, exact prefix, marker, success/fatal result, unchanged incomplete tail, recovered state. Explicit absence of AOF mutation and shutdown sync under never. | `focused-m7d-final.log`, pass |
| R8 `ordinary_preparation_and_noop_matrix`, `m7d_partial_composite_failure_discards_followers` | `failed_reservations_and_discarded_plans_preserve_residency_and_ring`, `application_panic_and_barrier_failure_stop_reads_and_discard_unstarted_writes`, `composite_fifo_saturation_cancellation_and_shutdown_across_durability_policies` | Six ordinary format/policy tuples with DEL target/effect reservations, EXPIRE link reservation, missing DEL/EXPIRE and later checked recovery. Three gated partial-victim application panics with a queued reader and writer, fatal shutdown, discarded followers, all permits restored and exact whole composite after restart. | `focused-m7d-final.log`, pass |
| R8/R10 `recovery_and_repair_fault_matrix` | `initialization_and_recovery_fail_closed_at_each_boundary`, `scratch_reservation_failure_returns_no_owner_and_preserves_pair`, `repair_faults_preserve_original_and_never_return_a_live_handle`, `inherited_lock_repair_holds_both_locks_and_releases_on_disposal` | 90 initialization, 72 recovery and 45 repair-stage injections. Verify consumed occurrence, no replacement initialization, exact AOF, recovery marker, appropriate reopen/refusal, original AOF and metadata preservation before truncation, failure disposal and successful subsequent recovery only when valid. Repair uses its intrinsic always recovery barrier. | `focused-recovery-final.log`, pass |
| R8/R10 `repair_revalidation_preserves_source_pairs` | `explicit_repair_preserves_exact_pair_rechecks_and_reopens_twice`, `wrong_approval_changed_bytes_or_missing_preservation_refuse_truncation`, `composite_repair_requires_semantic_witness_and_format_bound_approval`, `composite_repair_refuses_missing_victim_and_mismatched_witness` | 15 independent-copy cases across all three effect configurations. Wrong approval, changed backup AOF, changed backup metadata, changed primary extent and changed primary metadata. Verify refusal, no truncation or primary-pair change, no lingering ownership lock and original pair unchanged. | `focused-revalidation-final.log`, pass |
| R9 `m7d_tcp_crash_matrix` | `tcp_crash_boundaries_replay_only_complete_mutations`, `composite_tcp_crash_checkpoints_and_independent_suffix_loss`, `read_only_floor_crash_then_rollback_uses_only_installed_metadata`, `inherited_lock_overlap_with_crash_child` | 294 child executions across 18 format/effect/policy/auth tuples. 222 real TCP mutation/drain cases and 72 recovery-stage cases before readiness. Append, partial (37 bytes), apply, applied, partial apply for composites, release, before write, partial reply, received reply, close, always covering-barrier stages, everysec due/drain barrier entry and directory replacement boundary, recovery replay/sync/metadata write/directory sync. Require exact checkpoint or full received reply and SIGKILL exit, rejected request and NOAUTH when applicable, exact literal record/CRC/marker, captured client bytes, source preservation, explicit repair of a copied partial tail, two reopens and accounting. | `focused-m7d-final.log`, 294 verified kills and 294 image outcome records, pass |
| R10 `offline_damage_and_restart_matrix` | `acknowledged_suffix_loss_and_damage_on_offline_copies`, `all_truncations_of_a_valid_suffix_are_classified`, `mixed_unknown_versions_and_corrupted_fixed_fields`, `chain_time_length_and_synchronized_marker_failures`, `never_resynchronizes_past_corrupt_interior_or_final_record` | Nine history configurations with at/below/above-marker complete-prefix cuts. Six below-marker whole-prefix refusals; 21 admissible prefix cases each reopened twice at four controlled topology/time/policy tuples. CRC corruption, incomplete tail, CRC-valid malformed complete record, bad sequence, decreasing time, wrong format, missing/expired composite victim, mismatched marker CRC and saved floor; independent copies refuse the expected error and retain the damaged pair. Historical approximate ceiling failure and unavailable restart clock refuse before service. | `focused-m7d-final.log`, pass |
| R10 state and accounting | `m6d_semantic_replay_model_changes_topology_policy_and_limits`, `m6d_replay_rejects_invalid_victims_incomplete_tail_and_restart_failures`, `m6d_versioned_legacy_replay_ceiling_saved_floor_and_no_historical_clock_reads`, `renewal_at_equality_survives_restart_between_deadlines_and_rollback` | Reuse the independent storage snapshot oracle on the real-file recovery cases. Reconstruct binary values, absolute deadlines, routing, local/global R/P/V/A, TTL ring and resident-index bijections. Restart at D-1, D, D+1 and below the saved floor with 1/3/16/64 shards and changed serving memory/durability policies. Every complete effect is applied as a whole; insufficient historical ceilings fail closed. | `focused-m7d-final.log`, pass |

## Applicability and limits

- `PartialApply` is specific to format-2 composite transitions. Format-1
  sampled-LRU rejection remains covered by the existing configuration/owner
  tests. Ordinary format-2 effects also run with noeviction.
- `always` covers each mutation; `everysec` covers due work and healthy dirty
  drain. `never` has no mutation or final-drain barrier. Initialization,
  recovery, floor publication and repair retain their independent barriers.
  Everysec scheduled work uses the existing controlled monotonic clock.
- A recovery checkpoint occurs before the listener announces its actual
  endpoint, so there is no client exchange at that checkpoint. Every mutation
  and drain case uses the actual loopback listener and both auth modes.
- The response-write fault is test-only and writes exactly two bytes of an
  actual five-byte `+OK` response before pausing. The due-barrier case records
  the observed reply prefix because release can race with the socket writer.
- Offline corruptions and copied-file suffix loss model damage independently
  of process death. They do not supply hardware durability evidence. The
  finite matrix supplements the existing exhaustive codec and semantic model
  tests. The all-36 integrated runtime tuple scenario belongs to R17.
- Repairs operate on independent copies in the new M7D cases. Fixtures are
  temporary, with checked subprocess cleanup and retained diagnostic logs on
  failures. The original image is compared before disposal.
