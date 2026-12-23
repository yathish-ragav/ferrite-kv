import threading
import unittest
from persistence_driver import aggregate, measure_worker
from persistence_workload import write_at
from smoke import key


class DriverTests(unittest.TestCase):
    def test_late_acknowledgment(self):
        calls = []
        class Client:
            def batch(self, commands, expected):
                calls.append((commands, expected))
        ticks = iter([1, 3, 4, 11])
        row = measure_worker(Client(), 1, 0, 10, threading.Event(), lambda: next(ticks))
        self.assertEqual(row, (0, [2], 1))
        self.assertEqual(calls[1], ([(b'SET', key(1), write_at(1, 0, 1)[1])], [b'OK']))
        result = aggregate([row], 1, 1)
        self.assertEqual(result['worker_counts'], [2])
        self.assertEqual(result['measured_writes'], 1)
        self.assertEqual(result['late_writes'], 1)

    def test_invalid_rows(self):
        for rows in ([(0, [], 1)], [(0, [0], 0)], [(0, [1], 2)], [(1, [1], 0)]):
            with self.assertRaises(ValueError):
                aggregate(rows, 1, 1)

    def test_concurrent_accounting(self):
        result = aggregate([(i, [i+1], i%2) for i in reversed(range(16))], 16, 5)
        self.assertEqual(result['acknowledged_writes'], 24)
        self.assertEqual(result['measured_writes'], 16)
        self.assertEqual(result['p99_ns'], 16)
