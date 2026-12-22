import unittest
from campaign import aggregate, schedule, stability, idle_fraction, ROWS, REPS


class CampaignTests(unittest.TestCase):
    def test_schedule(self):
        plan = list(schedule())
        self.assertEqual(len(plan), 48)
        for row in range(len(ROWS)):
            pairs = [[x for x in plan if x['row']==row and x['rep']==rep] for rep in range(REPS)]
            self.assertEqual(sum(p[0]['engine']=='ferrite' for p in pairs), 2)
            for pair in pairs:
                self.assertEqual(len(pair),2)
                self.assertEqual(pair[0]['seed'],pair[1]['seed'])
                self.assertNotEqual(pair[0]['engine'],pair[1]['engine'])
    def test_stability(self):
        self.assertEqual(stability([100]*10)['half_drift'],0)
        for bins in ([100]*5+[150]*5,[100]*9+[200]):
            with self.assertRaises(RuntimeError):
                stability(bins)
        with self.assertRaises(ValueError):
            stability([0]*10)
    def test_idle(self):
        self.assertEqual(idle_fraction({'cpu':'cpu 0 0 0 0 0 0 0 0'}, {'cpu':'cpu 25 0 0 75 0 0 0 0'}),.75)

    def test_aggregate(self):
        trials = [dict(spec, rate=100, late=0, operations=1000, latency=dict(batch_p50_upper_ns=1,
                       batch_p95_upper_ns=2, batch_p99_upper_ns=3), resources={})
                  for spec in schedule()]
        self.assertEqual(len(aggregate(trials)), 12)
        self.assertEqual(aggregate(trials)[0]['median_trial_latency']['batch_p99_upper_ns'], 3)
        with self.assertRaises(RuntimeError):
            aggregate(trials[:-1])
        trials[0]["late"] = 25
        with self.assertRaisesRegex(RuntimeError, "late completion"):
            aggregate(trials)
        trials[0]["late"] = 0
        trials[0]['rate'] = 200
        with self.assertRaises(RuntimeError):
            aggregate(trials)
