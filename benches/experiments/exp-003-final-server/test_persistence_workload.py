import unittest
from persistence_workload import *


class PersistenceWorkloadTests(unittest.TestCase):
    def test_budget(self):
        self.assertEqual(RECORD_BYTES, 336)
        self.assertLess(budget(MAX_WRITES), AOF_LIMIT)
        with self.assertRaises(ValueError):
            budget(MAX_WRITES + 1)

    def test_cohorts(self):
        self.assertEqual([i for w in range(16) for i in cohort(16, w)], list(range(KEYS)))

    def test_oracle(self):
        for clients in (1, 16):
            counts = [len(cohort(clients, w)) + 3 for w in range(clients)]
            expected = {i: value(i) for i in range(KEYS)}
            for w, count in enumerate(counts):
                for action in range(count):
                    i, v = write_at(clients, w, action)
                    expected[i] = v
            self.assertEqual(expected_values(clients, counts), expected)

    def test_partial(self):
        expected = expected_values(16, [1] + [0]*15)
        self.assertEqual(expected[0], value(0, 1))
        self.assertEqual(expected[1], value(1))

    def test_invalid(self):
        for clients, worker in [(2, 0), (16, 16), (1, -1)]:
            with self.assertRaises(ValueError):
                cohort(clients, worker)
        with self.assertRaises(ValueError):
            write_at(16, 0, MAX_WRITES // 16)
        with self.assertRaises(ValueError):
            expected_values(1, [-1])
