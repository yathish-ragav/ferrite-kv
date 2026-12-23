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

    def test_admission_recovery(self):
        import tempfile
        from pathlib import Path
        from unittest.mock import patch
        from campaign import admission
        def run(temps, expected=None, throttle_at=None):
            clock = [0]
            def sample(root):
                t = clock[0]
                return dict(time=t, memory=5*1024**3, disk=11*1024**3,
                            throttle={'cpu': int(t == throttle_at)},
                            temperatures={'sensor': temps(t)},
                            cpu=f'cpu 0 0 0 {100*t} 0 0 0 0')
            baseline = sample(None)
            with tempfile.TemporaryDirectory() as directory, \
                 patch('campaign.sample', side_effect=sample), \
                 patch('campaign.time.monotonic', side_effect=lambda: clock[0]), \
                 patch('campaign.time.sleep', side_effect=lambda n: clock.__setitem__(0, clock[0]+n)):
                path = Path(directory)/'admission.jsonl'
                if expected:
                    with self.assertRaisesRegex(RuntimeError, expected):
                        admission(Path(directory), baseline, path)
                else:
                    admission(Path(directory), baseline, path)
                self.assertEqual(len(path.read_text().splitlines()), clock[0]+1)
                return clock[0]
        self.assertEqual(run(lambda t: 50000), 7)
        self.assertEqual(run(lambda t: 56000 if t == 6 else 50000), 9)
        self.assertEqual(run(lambda t: 56000 if t else 50000, 'recovery timeout'), 120)
        self.assertEqual(run(lambda t: 85000 if t == 3 else 50000, 'thermal ceiling'), 3)
        self.assertEqual(run(lambda t: 50000, 'throttle counters changed', 3), 3)

    def test_practical(self):
        from campaign import practical_schedule, practical_summary
        for row in range(6):
            plan = practical_schedule(row)
            self.assertEqual(len(plan), 6)
            self.assertEqual({x['row'] for x in plan}, {row})
            self.assertEqual({x['seed'] for x in plan}, {42,43,44})
            trials = [dict(x, rate=100, stability=stability([100]*10), latency={'p99': 10}) for x in plan]
            self.assertFalse(any(x['variable'] for x in practical_summary(trials)))
            trials[0]['stability'] = stability([100]*5+[150]*5, strict=False)
            self.assertTrue(any(x['variable'] for x in practical_summary(trials)))
