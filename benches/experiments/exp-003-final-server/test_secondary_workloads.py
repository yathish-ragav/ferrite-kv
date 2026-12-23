import unittest
from secondary_workloads import preload, verify, dbsize


class Fake:
    def __init__(self):
        self.calls = []
    def batch(self, commands, expected):
        self.calls.extend(zip(commands, expected))
    def info(self):
        return dict(resident_entries=17, resident_payload_bytes=17*272)


class WorkloadTests(unittest.TestCase):
    def test_preload(self):
        c = Fake()
        preload(c, 17, True)
        self.assertEqual(len(c.calls), 34)
        self.assertEqual(sum(cmd[0] == b'EXPIRE' for cmd, _ in c.calls), 17)
        self.assertTrue(all(cmd[-1] == b'600' for cmd, _ in c.calls if cmd[0] == b'EXPIRE'))

    def test_verify(self):
        c = Fake()
        self.assertEqual(verify(c, 17)['resident_entries'], 17)
        with self.assertRaises(ValueError):
            verify(c, 18)

    def test_dbsize(self):
        c = Fake()
        times = iter([0, 0, 0, 100, 200, 200, 300, 10**9])
        r = dbsize(c, 17, 1, lambda: next(times))
        self.assertEqual(r['operations'], 2)
        self.assertEqual(r['p99_ns'], 100)
        self.assertEqual(c.calls, [((b'DBSIZE',), 17)]*2)
