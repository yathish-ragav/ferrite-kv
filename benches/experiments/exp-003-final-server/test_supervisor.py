import unittest
from supervisor import validate


class SupervisorTests(unittest.TestCase):
    def test_accounting(self):
        row = dict(kind='unqualified-memory-only', clients=16, pipeline=16, set_percent=5, seconds=1, seed=42, keys_verified=10000, gets=15, sets=1, batches=1, late_batch_operations=16, batch_p50_upper_ns=1, batch_p95_upper_ns=2, batch_p99_upper_ns=3)
        self.assertEqual(validate(row,16,16,5,1,42),16)
        for key, value in [('gets',14),('late_batch_operations',257),('batch_p99_upper_ns',1),('keys_verified',9999)]:
            with self.subTest(key=key), self.assertRaises(ValueError):
                validate(dict(row, **{key:value}),16,16,5,1,42)

    def test_qualification(self):
        from supervisor import qualification_guard
        from qualify import schedule
        baseline = dict(time=1, temperatures={'cpu': 50000})
        qualification_guard(baseline, baseline)
        for change in (dict(time=4), dict(temperatures={'cpu':85000}), dict(temperatures={'other':50000})):
            with self.assertRaises(RuntimeError):
                qualification_guard(dict(baseline, **change), baseline)
        self.assertEqual(list(schedule()), [(0,'ferrite',42),(0,'redis',42),(1,'redis',43),(1,'ferrite',43)])
