import unittest
from supervisor import validate


class SupervisorTests(unittest.TestCase):
    def test_accounting(self):
        row = dict(kind='unqualified-memory-only', clients=16, pipeline=16, set_percent=5, seconds=1, seed=42, keys_verified=10000, gets=15, sets=1, batches=1, late_batch_operations=16, batch_p50_upper_ns=1, batch_p95_upper_ns=2, batch_p99_upper_ns=3, completion_bins=[16])
        self.assertEqual(validate(row,16,16,5,1,42),16)
        for key, value in [('gets',14),('late_batch_operations',257),('batch_p99_upper_ns',1),('keys_verified',9999),('completion_bins',[0]),('completion_bins',[True]),('completion_bins',[8,8])]:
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

    def test_process_counters(self):
        import os
        from supervisor import process_sample, process_delta
        first = process_sample(os.getpid())
        self.assertEqual(first['pid'], os.getpid())
        self.assertGreater(first['rss_bytes'], 0)
        second = dict(first, time=first['time'] + 1,
                      cpu_ticks=first['cpu_ticks'] + os.sysconf('SC_CLK_TCK'))
        self.assertEqual(process_delta(first, second), 100)
        for change in (dict(start_ticks=-1), dict(cpu_ticks=-1), dict(time=first['time'])):
            with self.assertRaises(RuntimeError):
                process_delta(first, dict(second, **change))

    def test_campaign_baseline(self):
        from pathlib import Path
        from tempfile import TemporaryDirectory
        from unittest.mock import patch
        from supervisor import trial
        baseline = dict(time=1, memory=8*1024**3, disk=20*1024**3,
                        throttle={'cpu': 0}, temperatures={'cpu': 50000})
        current = dict(baseline, throttle={'cpu': 1})
        with TemporaryDirectory() as directory, patch('supervisor.sample', return_value=current), patch('supervisor.subprocess.Popen') as launch:
            with self.assertRaisesRegex(RuntimeError, 'throttle counters changed'):
                trial(Path(directory), Path(directory)/'trial', 'ferrite', 1, 1, 0, 42, 10, 'image', qualification=True, campaign_baseline=baseline)
            launch.assert_not_called()

    def test_controlled_affinity(self):
        from unittest.mock import patch
        from supervisor import launch_args, verify_affinity, SERVER_CPUS, DRIVER_CPUS
        self.assertFalse(SERVER_CPUS & DRIVER_CPUS)
        self.assertEqual(launch_args(['server'], SERVER_CPUS), ['taskset','-c','0,1,2,3','server'])
        self.assertEqual(launch_args(['server'], None), ['server'])
        with patch('supervisor.os.sched_getaffinity', return_value={4,5,6,7}):
            self.assertEqual(verify_affinity(123, DRIVER_CPUS), [4,5,6,7])
            with self.assertRaisesRegex(RuntimeError, 'affinity mismatch'):
                verify_affinity(123, SERVER_CPUS)
