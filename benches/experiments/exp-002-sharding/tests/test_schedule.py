from collections import Counter
from copy import deepcopy
from itertools import product
import unittest

from _support import smoke_plan
from supervisor.configuration import Invalid, default_config, identity
from supervisor.schedule import SplitMix64, generate, verify


class ScheduleTests(unittest.TestCase):
    def test_primary_matrix_and_balance_independently(self):
        schedule = generate(default_config("primary"))
        runs = schedule["runs"]
        expected = {(s, c, m, d) for s, c, m, d in product(
            (1, 4, 16, 64), (1, 16, 64, 128), ("100/0", "95/5", "50/50"), ("uniform", "hot"))
            if d == "uniform" or c == 64}
        self.assertEqual(len(expected), 60)
        self.assertEqual(len(runs), 300)
        self.assertEqual(len({run["logical_run_id"] for run in runs}), 300)
        self.assertEqual(Counter(run["seed"] for run in runs),
                         {seed: 60 for seed in range(200201, 200206)})
        positions = Counter()
        for i in range(5):
            block = runs[i * 60:(i + 1) * 60]
            self.assertEqual({(r["shards"], r["clients"], r["mix"], r["distribution"])
                              for r in block}, expected)
            groups = set()
            for start in range(0, 60, 4):
                four = block[start:start + 4]
                group_ids = {row["group_id"] for row in four}
                self.assertEqual(len(group_ids), 1)
                groups.update(group_ids)
                for slot, row in enumerate(four):
                    if i < 4:
                        positions[row["workload_id"], row["shards"], slot] += 1
            self.assertEqual(len(groups), 15)
        self.assertEqual(len(positions), 15 * 4 * 4)
        self.assertEqual(set(positions.values()), {1})

    def test_pilot_order_and_matched_worker_repetitions(self):
        rows = generate(default_config("pilot"))["runs"]
        self.assertEqual([row["workload_id"] for row in rows],
                         [f"P{i}" for i in range(1, 9)] + ["P4", "P5", "P4", "P4", "P5", "P5"])
        self.assertEqual([row["driver_workers"] for row in rows], [4] * 8 + [8, 8, 8, 4, 8, 4])
        for case, shard, clients in (("p4", 16, 64), ("p5", 64, 128)):
            for repetition in (1, 2):
                pair = [r for r in rows if r["group_id"] == f"b01-{case}-r{repetition}"]
                self.assertEqual({r["driver_workers"] for r in pair}, {4, 8})
                self.assertEqual({(r["shards"], r["clients"], r["mix"], r["seed"]) for r in pair},
                                 {(shard, clients, "100/0", 200200)})
        self.assertEqual(len({row["logical_run_id"] for row in rows}), 14)

    def test_golden_schedules_and_rng(self):
        for mode, fingerprint in (
            ("pilot", "0815b3f79067e0cc3f1a06f064e3b9a24412e1c79a1f5da344c0a5d59933a611"),
            ("primary", "6924a0a27da91a6ab795dc2b5ec3d37d071565e0c2cc6d8512e83ce4fd604c4f"),
        ):
            self.assertEqual(identity(generate(default_config(mode))), fingerprint)
        rng = SplitMix64(0)
        self.assertEqual([f"{rng.next():016x}" for _ in range(5)],
                         ["e220a8397b1dcdaf", "6e789e6aa1b965f4", "06c45d188009454f",
                          "f88bb8a8724c81ec", "1b39896a51a8749b"])

    def test_reject_duplicate_inconsistent_and_unsupported_runs(self):
        config = default_config("primary")
        good = generate(config)
        for key, value in (("logical_run_id", good["runs"][1]["logical_run_id"]), ("shards", 3),
                           ("clients", True), ("mix", "80/20"), ("distribution", "zipf"),
                           ("seed", 200200), ("driver_workers", 8)):
            with self.subTest(key=key), self.assertRaises(Invalid):
                invalid = deepcopy(good)
                invalid["runs"][0][key] = value
                verify(invalid, config)
        good["runs"].pop()
        with self.assertRaises(Invalid):
            verify(good, config)

    def test_smoke_matches_workload_across_shards(self):
        _, plan = smoke_plan()
        a, b = plan["runs"]
        self.assertEqual((a["shards"], b["shards"]), (1, 64))
        for key in a.keys() - {"logical_run_id", "shards"}:
            self.assertEqual(a[key], b[key])
