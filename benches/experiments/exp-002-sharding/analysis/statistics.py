"""Run-level estimands and exact descriptive summaries."""

from collections import defaultdict
from fractions import Fraction

from supervisor.configuration import require

OPERATIONS = ("all", "get", "set")
LATENCY = ("p50_ns", "p95_ns", "p99_ns")
FACTORS = ("distribution", "clients", "mix", "shards")


def quantile(values, probability):
    ordered = sorted(values)
    require(bool(ordered), "quantile requires observations")
    index = (len(ordered) - 1) * probability
    left, remainder = divmod(index.numerator, index.denominator)
    if not remainder:
        return ordered[left]
    weight = Fraction(remainder, index.denominator)
    return ordered[left] + (ordered[left + 1] - ordered[left]) * weight


def describe(values):
    values = [Fraction(value) for value in values]
    center = quantile(values, Fraction(1, 2))
    q1, q3 = (quantile(values, Fraction(p, 4)) for p in (1, 3))
    return {"n": len(values), "median": center, "min": min(values), "max": max(values),
            "q1": q1, "q3": q3, "iqr": q3 - q1,
            "mad": quantile([abs(value - center) for value in values], Fraction(1, 2))}


def ratio(numerator, denominator):
    require(denominator > 0, "nonpositive comparison denominator")
    return Fraction(numerator, denominator)


def run_metrics(row, attempt, report):
    measured = report["measurement"]
    duration = report["configuration"]["measurement_seconds"]
    inside, late, cohort = (measured["in_window"], measured["late"], report["cohort"])
    attempts = [sum(client["cohort"]["attempted"][i] for client in report["clients"]) for i in range(2)]
    result = row | {key: attempt[key] for key in ("attempt_id", "generation")} | {
        "measurement_seconds": duration,
        "late_fraction": ratio(sum(late), sum(cohort)),
    }
    for index, name in enumerate(OPERATIONS):
        selected = slice(None) if name == "all" else slice(index - 1, index)
        histogram = measured["latency"][name]
        count = histogram["count"]
        result.update({f"{name}_{key}": sum(values[selected]) for key, values in (
            ("attempted", attempts), ("completed", cohort), ("in_window", inside), ("late", late))})
        result[f"{name}_throughput_ops_s"] = ratio(sum(inside[selected]), duration)
        for key, value in histogram.items():
            if key != "buckets":
                result[f"{name}_latency_{key}"] = value
        result[f"{name}_latency_mean_ns"] = ratio(histogram["sum_ns"], count) if count else None

    clients = []
    for client in report["clients"]:
        item = {"client_id": client["id"], "fingerprint": client["fingerprint"]}
        for name, counts in (("warmup_attempted", client["warmup"]["attempted"]),
                             ("warmup_completed", client["warmup"]["successful"]),
                             ("attempted", client["cohort"]["attempted"]),
                             ("completed", client["cohort"]["successful"]),
                             ("in_window", client["completion"]["in_window"]),
                             ("late", client["completion"]["late"])):
            item.update(zip((f"get_{name}", f"set_{name}"), counts))
        clients.append(item)
    seconds = [{"second_index": i, "window": "measurement" if i < duration else "drain",
                "all_completions_per_second": get + sets, "get_completions_per_second": get,
                "set_completions_per_second": sets}
               for i, (get, sets) in enumerate(measured["per_second"])]
    return result, clients, seconds


def configuration_summary(runs):
    matrix = defaultdict(list)
    for run in runs:
        matrix[tuple(run[key] for key in FACTORS)].append(run)
    result = []
    for factors, group in sorted(matrix.items()):
        require(len(group) == 5 and len({run["block_id"] for run in group}) == 5,
                "configuration must contain five distinct blocks")
        row = dict(zip(FACTORS, factors)) | {"eligible_runs": len(group)}
        for op in OPERATIONS:
            for metric in ("throughput_ops_s", *(f"latency_{latency}" for latency in LATENCY)):
                key = f"{op}_{metric}"
                values = [run[key] for run in group if run[key] is not None]
                summary = describe(values) if values else dict.fromkeys(
                    ("n", "median", "min", "max", "q1", "q3", "iqr", "mad"))
                row.update({f"{key}_{name}": value for name, value in summary.items()})
        result.append(row)
    require(len(result) == 60, "expected 60 configurations")
    return result
