"""Frozen matched groups and a platform-independent schedule."""

from collections import Counter, defaultdict
from itertools import product

from .configuration import (CLIENTS, DISTRIBUTIONS, MIXES, SHARDS, U64, exact, fields,
                            identity, integer, require)

SCHEDULE_SCHEMA = "exp002-schedule-v1"
ALGORITHM = "splitmix64-fisher-yates-cyclic-v1"
GAMMA = 0x9E3779B97F4A7C15

# Case, shards, clients, mix, distribution.
PILOT = (
    ("P1", 1, 1, "100/0", "uniform"),
    ("P2", 16, 1, "100/0", "uniform"),
    ("P3", 1, 64, "100/0", "uniform"),
    ("P4", 16, 64, "100/0", "uniform"),
    ("P5", 64, 128, "100/0", "uniform"),
    ("P6", 1, 64, "50/50", "uniform"),
    ("P7", 16, 64, "95/5", "hot"),
    ("P8", 64, 128, "50/50", "hot"),
)
DIAGNOSTICS = (("P4", 1, 8), ("P5", 1, 8), ("P4", 2, 8), ("P4", 2, 4),
               ("P5", 2, 8), ("P5", 2, 4))


def mix64(word):
    word = ((word ^ (word >> 30)) * 0xBF58476D1CE4E5B9) & U64
    word = ((word ^ (word >> 27)) * 0x94D049BB133111EB) & U64
    return word ^ (word >> 31)


class SplitMix64:
    def __init__(self, seed):
        self.state = seed

    def next(self):
        self.state = (self.state + GAMMA) & U64
        return mix64(self.state)

    def bounded(self, bound):
        threshold = (1 << 64) % bound
        while True:
            sample = self.next()
            if sample >= threshold:
                return sample % bound

    def shuffle(self, values):
        values = list(values)
        for i in range(len(values) - 1, 0, -1):
            j = self.bounded(i + 1)
            values[i], values[j] = values[j], values[i]
        return values


def workloads():
    return list(product(("uniform",), CLIENTS, MIXES)) + [
        ("hot", 64, mix) for mix in MIXES
    ]


def workload_id(distribution, clients, mix):
    return f"{distribution}-c{clients}-g{mix.split('/')[0]}"


def row(block, group, workload, shard, clients, mix, distribution, seed, workers):
    return {
        "block_id": block, "group_id": group, "workload_id": workload,
        "logical_run_id": f"{group}-s{shard}-w{workers}", "shards": shard,
        "clients": clients, "mix": mix, "distribution": distribution,
        "seed": seed, "driver_workers": workers,
    }


def fixed_rows(config):
    seed = config["block_seeds"][0]
    if config["campaign_mode"] == "smoke":
        return [row("b01", "b01-smoke", "smoke", shard, 16, "95/5", "uniform", seed, 4)
                for shard in (1, 64)]
    cases = {case[0]: case[1:] for case in PILOT}
    order = [(case, 1, 4) for case in cases] + list(DIAGNOSTICS)
    return [row("b01", f"b01-{case.lower()}-r{rep}", case, *cases[case], seed, workers)
            for case, rep, workers in order]


def generate(config):
    mode, seed = config["campaign_mode"], config["schedule_seed"]
    if mode == "primary":
        rng = SplitMix64(seed)
        matrix = workloads()
        initial = {work: rng.shuffle(SHARDS) for work in matrix}
        rows = []
        for index, block_seed in enumerate(config["block_seeds"]):
            block = f"b{index + 1:02d}"
            for work in rng.shuffle(matrix):
                name = workload_id(*work)
                order = initial[work]
                order = order[index:] + order[:index] if index < 4 else rng.shuffle(SHARDS)
                distribution, clients, mix = work
                rows.extend(row(block, f"{block}-{name}", name, shard, clients, mix,
                                distribution, block_seed, config["driver_workers"])
                            for shard in order)
    else:
        rows = fixed_rows(config)
    result = {
        "schema": SCHEDULE_SCHEMA, "algorithm": ALGORITHM,
        "plan_id": f"exp002-{mode}-{identity(config)[:24]}",
        "campaign_mode": mode, "configuration_sha256": identity(config),
        "schedule_seed": seed, "runs": rows,
    }
    verify(result, config)
    return result


def verify(schedule, config):
    """Check plan invariants without replaying the randomizer."""
    fields(schedule, "schema algorithm plan_id campaign_mode configuration_sha256 schedule_seed runs",
           "schedule")
    mode = config["campaign_mode"]
    exact(schedule["schema"], SCHEDULE_SCHEMA, "schedule schema")
    exact(schedule["algorithm"], ALGORITHM, "schedule algorithm")
    exact(schedule["campaign_mode"], mode, "schedule mode")
    exact(schedule["schedule_seed"], config["schedule_seed"], "schedule seed")
    exact(schedule["configuration_sha256"], identity(config), "schedule configuration identity")
    exact(schedule["plan_id"], f"exp002-{mode}-{identity(config)[:24]}", "plan identity")
    rows = schedule["runs"]
    require(type(rows) is list and len(rows) == {"primary": 300, "pilot": 14, "smoke": 2}[mode],
            "incorrect schedule cardinality")
    ids = set()
    for run in rows:
        fields(run, "block_id group_id workload_id logical_run_id shards clients mix distribution "
               "seed driver_workers", "logical run")
        for key in ("block_id", "group_id", "workload_id", "logical_run_id"):
            require(type(run[key]) is str, f"invalid {key}")
        for key, domain in (("shards", SHARDS), ("clients", CLIENTS), ("driver_workers", (4, 8))):
            require(integer(run[key], key) in domain, f"unsupported {key}")
        require(run["mix"] in MIXES and run["distribution"] in DISTRIBUTIONS, "unsupported workload")
        require(integer(run["seed"], "run seed") in config["block_seeds"], "wrong run seed")
        require(run["logical_run_id"] not in ids, "duplicate logical run")
        ids.add(run["logical_run_id"])
    if mode != "primary":
        exact(rows, fixed_rows(config), "frozen case ordering")
        return

    expected = set(workloads())
    positions = defaultdict(list)
    for block_number, seed in enumerate(config["block_seeds"], 1):
        block = f"b{block_number:02d}"
        start = (block_number - 1) * 60
        seen = Counter()
        for group_start in range(start, start + 60, 4):
            group = rows[group_start:group_start + 4]
            order = [run["shards"] for run in group]
            require(set(order) == set(SHARDS), "invalid matched shard group")
            first = group[0]
            work = (first["distribution"], first["clients"], first["mix"])
            require(work in expected, "workload outside primary matrix")
            name = workload_id(*work)
            seen[work] += 1
            for run in group:
                exact(run, row(block, f"{block}-{name}", name, run["shards"],
                               work[1], work[2], work[0], seed, config["driver_workers"]),
                      "matched run")
            if block_number <= 4:
                positions[work].append(order)
        require(seen == Counter(expected), "incorrect block matrix")
    for orders in positions.values():
        first = orders[0]
        require(orders == [first[i:] + first[:i] for i in range(4)],
                "unbalanced cyclic shard orders")
