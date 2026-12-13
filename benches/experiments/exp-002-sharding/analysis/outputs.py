"""Exclusive, deterministic analysis output publication."""

import csv
from fractions import Fraction
import io
from pathlib import Path

from supervisor.configuration import canonical, require
from supervisor.provenance import sha256

from . import IMPLEMENTATION, SCHEMA, SYNTHETIC_LABEL
from .comparisons import pair_clients, pair_shards, summarize_pairs
from .evidence import SYNTHETIC
from .figures import figures, number
from .hypotheses import evaluate
from .statistics import configuration_summary


def encoded(value):
    if isinstance(value, Fraction):
        return number(value, 9)
    if isinstance(value, dict):
        return {key: encoded(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [encoded(item) for item in value]
    return value


def write(path, raw):
    with path.open("xb") as stream:
        stream.write(raw)


def write_json(path, document):
    write(path, canonical(encoded(document)))


def write_csv(path, rows, label):
    require(bool(rows), "structured result table is empty")
    stream = io.StringIO(newline="")
    columns = list(rows[0]) + ["evidence_class"]
    writer = csv.DictWriter(stream, columns, lineterminator="\n")
    writer.writeheader()
    writer.writerows(encoded(row) | {"evidence_class": label} for row in rows)
    write(path, stream.getvalue().encode("utf-8"))


def pilot_report(snapshot):
    groups = {}
    for run in snapshot.runs:
        if run["workload_id"] in ("P4", "P5"):
            groups.setdefault(run["group_id"], {})[run["driver_workers"]] = run
    fields = ("all_throughput_ops_s", "all_latency_p50_ns", "all_latency_p95_ns", "all_latency_p99_ns")
    comparisons = []
    for group, pair in sorted(groups.items()):
        require(set(pair) == {4, 8} and pair[4]["generation"] == pair[8]["generation"],
                "pilot worker pair is incomplete")
        comparisons.append({"group_id": group, "four_workers": pair[4]["logical_run_id"],
                            "eight_workers": pair[8]["logical_run_id"],
                            "eight_minus_four": {name: pair[8][name] - pair[4][name] for name in fields}})
    return {"worker_comparisons": comparisons, "run_observations": snapshot.pilot,
            "qualification": "pending operator review"}


def implementation_hashes():
    experiment = Path(__file__).resolve().parents[1]
    return {str(path.relative_to(experiment)): sha256(path)
            for path in sorted([experiment / "analyze.py", *experiment.glob("analysis/*.py"),
                                *experiment.glob("supervisor/*.py")])}


def publish(snapshot, source, destination, report_kind):
    source = source.resolve(strict=True)
    destination = destination.parent.resolve(strict=True) / destination.name
    require(not destination.is_relative_to(source), "analysis output cannot be written inside source campaign")
    require(report_kind in ("validation", "primary", "pilot"), "unknown analysis report kind")
    classification = snapshot.validation["classification"]
    label = SYNTHETIC_LABEL if classification == SYNTHETIC else classification
    if report_kind == "primary":
        require(snapshot.config["campaign_mode"] == "primary" and
                snapshot.validation["complete"] and len(snapshot.runs) == 300 and
                classification == SYNTHETIC, "primary results unavailable under the current evidence contract")
        configurations = configuration_summary(snapshot.runs)
        shard_pairs, client_pairs = pair_shards(snapshot.runs), pair_clients(snapshot.runs)
        shard_summary = summarize_pairs(shard_pairs, ("speedup",))
        client_summary = summarize_pairs(client_pairs, ("speedup", "per_client_efficiency"))
        hypotheses = evaluate(shard_pairs)
    if report_kind == "pilot":
        require(snapshot.config["campaign_mode"] == "pilot" and snapshot.validation["complete"],
                "pilot diagnostics require a complete pilot campaign")
        diagnostics = pilot_report(snapshot)
    destination.mkdir(mode=0o700)
    manifest = snapshot.manifest
    provenance = manifest["provenance"]
    write_json(destination / "analysis-manifest.json", {
        "schema": SCHEMA, "implementation_version": IMPLEMENTATION, "implementation_sha256": implementation_hashes(),
        "report": "synthetic-primary-test" if report_kind == "primary" else report_kind,
        "evidence_class": label, "campaign_id": manifest["campaign_id"],
        "configuration_sha256": provenance["configuration_sha256"], "schedule_sha256": provenance["schedule_sha256"],
        "source_revision": provenance["source"]["revision"], "recorded_executables": provenance["executables"],
        "recorded_build_evidence_kind": provenance["build"]["evidence_kind"],
        "evidence_sha256": snapshot.validation["hashes"],
        "primary_performance_eligible": False,
    })
    write_json(destination / "validation-summary.json", snapshot.validation | {"evidence_class": label})
    write_json(destination / "exclusions.json", snapshot.exclusions | {"evidence_class": label})
    if report_kind in ("pilot", "primary"):
        write_csv(destination / "run-metrics.csv", snapshot.runs, label)
        write_csv(destination / "client-counts.csv", snapshot.clients, label)
        write_csv(destination / "per-second.csv", snapshot.seconds, label)
    if report_kind == "pilot":
        write_json(destination / "pilot-diagnostics.json", diagnostics | {"evidence_class": label})
    if report_kind == "primary":
        write_csv(destination / "configuration-summary.csv", configurations, label)
        write_csv(destination / "paired-shard-speedups.csv", shard_pairs, label)
        write_csv(destination / "shard-speedup-summary.csv", shard_summary, label)
        write_csv(destination / "concurrency-scaling.csv", client_pairs, label)
        write_csv(destination / "concurrency-summary.csv", client_summary, label)
        write_json(destination / "hypotheses.json", {"evidence_class": label, "hypotheses": hypotheses})
        hypothesis_rows = []
        for hypothesis in hypotheses:
            record = {k: v for k, v in hypothesis.items() if k not in ("effect_by_block", "effect")}
            record.update(hypothesis["effect_by_block"])
            record.update(hypothesis["effect"])
            hypothesis_rows.append(record)
        write_csv(destination / "hypotheses.csv", hypothesis_rows, label)
        graph_path = destination / "figures"
        graph_path.mkdir()
        for name, svg in figures(configurations, shard_summary, snapshot.runs, synthetic=True).items():
            write(graph_path / name, svg.encode("utf-8"))
    names = sorted(path.relative_to(destination) for path in destination.rglob("*") if path.is_file())
    write(destination / "SHA256SUMS", "".join(f"{sha256(destination / name)}  {name.as_posix()}\n"
                                              for name in names).encode("ascii"))
