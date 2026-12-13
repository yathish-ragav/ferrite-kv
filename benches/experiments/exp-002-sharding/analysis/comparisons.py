"""Matched comparisons across shard and client counts."""

from collections import defaultdict

from supervisor.configuration import SHARDS, CLIENTS, require

from .statistics import FACTORS, describe, ratio


def index_runs(runs):
    result = {}
    for run in runs:
        key = (run["block_id"], *(run[factor] for factor in FACTORS))
        require(key not in result, "duplicate active block observation")
        result[key] = run
    return result


def pair_shards(runs):
    indexed = index_runs(runs)
    result = []
    for (block, distribution, clients, mix, shards), run in sorted(indexed.items()):
        control = indexed.get((block, distribution, clients, mix, 1))
        require(control is not None and
                all(control[key] == run[key] for key in ("group_id", "generation", "seed")),
                "missing or incompatible active shard control")
        result.append({key: run[key] for key in (*FACTORS, "block_id", "group_id", "generation", "seed")} | {
            "speedup": ratio(run["all_throughput_ops_s"], control["all_throughput_ops_s"]),
        })
    counts = defaultdict(set)
    for record in result:
        counts[record["group_id"]].add(record["shards"])
    require(len(counts) == 75 and all(count == set(SHARDS) for count in counts.values()),
            "invalid primary matched group cardinality")
    return result


def pair_clients(runs):
    indexed = index_runs(run for run in runs if run["distribution"] == "uniform")
    result = []
    for (block, distribution, clients, mix, shards), run in sorted(indexed.items()):
        control = indexed.get((block, distribution, 1, mix, shards))
        require(control is not None and run["seed"] == control["seed"] and clients in CLIENTS,
                "missing or incompatible one-client control")
        effect = ratio(run["all_throughput_ops_s"], control["all_throughput_ops_s"])
        result.append({key: run[key] for key in (*FACTORS, "block_id", "seed")} | {
            "speedup": effect, "per_client_efficiency": effect / clients,
        })
    require(len(result) == 240, "invalid uniform scaling cardinality")
    return result


def summarize_pairs(pairs, metrics):
    groups = defaultdict(list)
    for row in pairs:
        groups[tuple(row[key] for key in FACTORS)].append(row)
    result = []
    for factors, observations in sorted(groups.items()):
        require(len(observations) == 5 and len({row["block_id"] for row in observations}) == 5,
                "paired comparison requires five distinct blocks")
        row = dict(zip(FACTORS, factors))
        for metric in metrics:
            row.update({f"{metric}_{key}": value for key, value in
                        describe(item[metric] for item in observations).items()})
        result.append(row)
    return result
