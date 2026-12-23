import unittest
from collections import Counter
from campaign import shard_schedule, shard_summary
from supervisor import trial


class ShardTests(unittest.TestCase):
    def test_schedule(self):
        plan = list(shard_schedule())
        self.assertEqual(len(plan), 24)
        self.assertEqual(len(Counter((s['rep'], s['percent'], s['shards']) for s in plan)), 24)
        self.assertTrue(all(s['seed']==42+s['rep'] and s['clients']==16 and s['pipeline']==1 for s in plan))

    def test_summary(self):
        rows = [dict(s, rate=100, stability=dict(iqr_fraction=0, half_drift=0, max_deviation=0),
                     latency=dict(batch_p99_upper_ns=1)) for s in shard_schedule()]
        self.assertEqual(len(shard_summary(rows)), 8)
        rows[0]['stability']['iqr_fraction'] = .11
        self.assertTrue(shard_summary(rows)[0]['variable'])
        with self.assertRaises(RuntimeError):
            shard_summary(rows[:-1])
        rows[0]['shards'] = 64
        with self.assertRaises(RuntimeError):
            shard_summary(rows)

    def test_invalid_shards(self):
        for engine, shards in [('ferrite', 3), ('ferrite', True), ('redis', 4)]:
            with self.assertRaises(ValueError):
                trial(None, None, engine, 16, 1, 0, 42, 10, None, shards=shards)
