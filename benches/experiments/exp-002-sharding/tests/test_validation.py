from copy import deepcopy
import unittest

from _support import GOLDEN_MEASURE_CLIENT, expected_smoke, report
from supervisor.configuration import Invalid, canonical
from supervisor.validation import DriverFailure, bounds, client_fingerprint, validate_report


class ValidationTests(unittest.TestCase):
    def setUp(self):
        self.smoke = expected_smoke()
        self.measure = self.smoke | {"mode": "measure", "clients": 1,
                                     "measurement_seconds": 2, "warmup_seconds": 1}

    def test_valid_smoke_report_matches_accepted_golden_vector(self):
        correct = report(self.smoke)
        self.assertEqual(correct["workload"]["fingerprint"], "d74055293b888f79")
        self.assertEqual(validate_report(canonical(correct), 0, self.smoke), correct)

    def test_valid_synthetic_measurement_matches_accepted_stream(self):
        self.assertEqual(client_fingerprint(200200, 0, "95/5", "uniform", 163840),
                         GOLDEN_MEASURE_CLIENT)
        correct = report(self.measure)
        self.assertEqual(validate_report(canonical(correct), 0, self.measure), correct)
        self.assertEqual(bounds(1738)[1], 5_000_000_000)

    def test_malformed_output_records(self):
        valid = canonical(report(self.smoke))
        for raw in (b"", b"\xff\n", valid[:-1], valid * 2,
                    b'{"schema":"x","schema":"y"}\n', b'{"invalid":NaN}\n'):
            with self.subTest(raw=raw[:30]), self.assertRaises(Invalid):
                validate_report(raw, 0, self.smoke)
        with self.assertRaisesRegex(Invalid, "nonzero"):
            validate_report(valid, 1, self.smoke)
        with self.assertRaises(DriverFailure) as error:
            validate_report(b"", 1, self.smoke)
        self.assertEqual(error.exception.category, "execution_failure")

    def test_missing_unknown_and_inconsistent_smoke_fields(self):
        original = report(self.smoke)
        for name in original:
            with self.subTest(name=name), self.assertRaises(Invalid):
                invalid = original.copy()
                del invalid[name]
                validate_report(canonical(invalid), 0, self.smoke)
        for mutation in (
            lambda r: r.update(extra=1),
            lambda r: r.update(schema="exp002-driver-v2"),
            lambda r: r.update(status="successful"),
            lambda r: r.update(correctness="unverified"),
            lambda r: r.update(timeouts=False),
            lambda r: r.update(failure={"cleanup_complete": False}),
            lambda r: r.update(measurement={}),
            lambda r: r["configuration"].update(seed=200201),
            lambda r: r["configuration"].update(pipeline_depth=True),
            lambda r: r["workload"].update(key_count=1),
            lambda r: r["workload"].update(fingerprint="0000000000000000"),
            lambda r: r["clients"][0].update(id=False),
            lambda r: r["clients"][1].update(fingerprint=r["clients"][0]["fingerprint"]),
            lambda r: r["clients"][0].update(completion={}),
            lambda r: r["clients"][0]["cohort"].update(consumed=39),
            lambda r: r["clients"][0]["cohort"].update(full_cycles=True),
            lambda r: r["clients"][0]["warmup"].update(attempted=[37, 3]),
            lambda r: r["warmup"].__setitem__(0, 2**64),
        ):
            invalid = deepcopy(original)
            mutation(invalid)
            with self.assertRaises(Invalid):
                validate_report(canonical(invalid), 0, self.smoke)

    def test_reconcile_measured_counts_and_histograms(self):
        original = report(self.measure)
        for mutation in (
            lambda r: r.update(measurement=None),
            lambda r: r["measurement"].update(in_window=[False, 0]),
            lambda r: r["measurement"].update(late=[1, 0]),
            lambda r: r["clients"][0]["completion"].update(per_second=[]),
            lambda r: r["measurement"]["per_second"].reverse(),
            lambda r: r["measurement"]["latency"]["all"].update(count=2),
            lambda r: r["measurement"]["latency"]["get"].update(buckets=[[5, 0]]),
            lambda r: r["measurement"]["latency"]["get"].update(p99_ns=6),
            lambda r: r["measurement"]["latency"]["get"].update(sum_ns=6),
            lambda r: r["measurement"]["latency"]["get"].update(min_ns=4),
            lambda r: r["measurement"]["latency"]["set"].update(min_ns=0),
            lambda r: r["measurement"]["latency"]["all"].update(
                buckets=[[6, 1]], sum_ns=6, min_ns=6, max_ns=6, p50_ns=6, p95_ns=6, p99_ns=6),
        ):
            invalid = deepcopy(original)
            mutation(invalid)
            with self.assertRaises(Invalid):
                validate_report(canonical(invalid), 0, self.measure, [GOLDEN_MEASURE_CLIENT])

    def test_reject_zero_in_window_even_with_reconciled_late_data(self):
        result = report(self.measure)
        bins = [[0, 0], [0, 0], [1, 0]] + [[0, 0]] * 4
        for complete in (result["measurement"], result["clients"][0]["completion"]):
            complete.update(in_window=[0, 0], late=[1, 0], per_second=bins)
        with self.assertRaisesRegex(Invalid, "no successful in-window"):
            validate_report(canonical(result), 0, self.measure, [GOLDEN_MEASURE_CLIENT])

    def test_classifies_driver_correctness_and_cleanup_failures(self):
        source = report(self.smoke)
        failure = {"phase": "final_verification", "cleanup_complete": True,
                   "code": "incorrect_value_bytes", "client_id": None, "operation": None,
                   "key_index": 10, "write_attempted": None}
        source.update(status="invalid", correctness="unverified", errors=1, failure=failure,
                      workload=None, warmup=None, cohort=None, clients=None, measurement=None)
        for cleanup, category in ((True, "correctness_failure"), (False, "cleanup_failure")):
            failure["cleanup_complete"] = cleanup
            with self.assertRaises(DriverFailure) as error:
                validate_report(canonical(source), 1, self.smoke)
            self.assertEqual(error.exception.category, category)
        failure["cleanup_complete"] = 1
        with self.assertRaisesRegex(Invalid, "cleanup flag"):
            validate_report(canonical(source), 1, self.smoke)
