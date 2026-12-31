"""Driver-free checks for the paired benchmark. Run python -B tests/test_lab_trials.py."""

import http.client
import unittest
from types import SimpleNamespace
from unittest.mock import call, patch

if __package__:
    from . import lab_trials as trials
else:
    import lab_trials as trials


class LabTrials(unittest.TestCase):
    def test_repeat_reverses_drivers_and_rotates_unique_cases(self):
        ab = ("baseline", "candidate")
        ba = ("candidate", "baseline")
        self.assertEqual(list(trials.schedule(["tail", "shared", "tail"], 2)), [
            (1, "tail", ab), (1, "shared", ab), (2, "shared", ba), (2, "tail", ba),
        ])

    def test_summary_pairs_times_before_taking_the_median(self):
        def sample(seconds):
            return dict(elapsed_s=seconds, first_progress_s=seconds / 4,
                        useful_mib_s=8 / seconds, request_count=5, extra_bytes=1,
                        max_range_bytes=2 * trials.MIB, peak_server_responses=2)

        pairs = [dict(baseline=sample(a), candidate=sample(b))
                 for a, b in [(1, 2), (4, 8), (8, 1)]]
        result = trials.summarize(pairs)
        self.assertEqual(result["median_paired_speedup"], 0.5)
        self.assertEqual(result["paired_speedups"], [0.5, 0.5, 8])
        self.assertEqual(result["baseline"]["median_s"], 4)
        self.assertEqual(result["baseline"]["median_first_progress_s"], 1)
        self.assertEqual(result["candidate"]["median_useful_mib_s"], 4)
        self.assertEqual(result["median_seconds_saved"], -1)
        self.assertEqual(result["candidate_wins"], 1)
        self.assertEqual(result["candidate"]["median_max_range_bytes"], 2 * trials.MIB)

    def test_simultaneous_reservations_share_bandwidth_and_idle_time_earns_no_credit(self):
        link = trials.SharedLink(4)
        with patch.object(trials, "perf_counter", side_effect=[1, 1, 10]):
            self.assertEqual(link.reserve(trials.MIB), 1.25)
            self.assertEqual(link.reserve(trials.MIB), 1.5)
            self.assertEqual(link.reserve(trials.MIB), 10.25)

    def test_smart_ranges_is_candidate_only_even_with_other_labs_enabled(self):
        for both, candidate in [(False, False), (True, False), (False, True)]:
            args = SimpleNamespace(adaptive=False, labs=both, candidate_labs=candidate, smart_ranges=True)
            settings = trials.lab_settings(args)
            self.assertNotIn("smart_ranges", settings["baseline"])
            self.assertEqual(settings["baseline"], trials.LABS if both else {})
            self.assertTrue(settings["candidate"].pop("smart_ranges"))
            self.assertEqual(settings["candidate"], trials.LABS if both or candidate else {})

    def test_adaptive_matches_the_desktop_preset(self):
        self.assertEqual(trials.lab_settings(SimpleNamespace(adaptive=True)), {
            "baseline": {},
            "candidate": dict(smart_ranges=True, predictive=True, disk=True, shadow=True),
        })

    def test_two_small_spans_can_start_before_mirror_admission(self):
        default = trials.CASES["mirror"]
        short = trials.replace(default, size_mib=11)
        self.assertTrue(trials.primary_can_finish(short, 2, trials.ADAPTIVE))
        self.assertFalse(trials.primary_can_finish(short, 2, {}))
        self.assertFalse(trials.primary_can_finish(default, 4, trials.ADAPTIVE))
        self.assertFalse(trials.primary_can_finish(default, 8, trials.ADAPTIVE))

    def test_probe_control_delays_only_the_initial_get(self):
        case = trials.Case(1, probe_delay_ms=160)
        data = memoryview(trials.fixture.payload(trials.MIB))
        with trials.fixture.fixture() as origin, patch.object(trials, "sleep") as sleep:
            trials.attach(origin, "primary", case, data)
            client = http.client.HTTPConnection(*origin.server_address, timeout=3)
            try:
                client.request("GET", trials.PATH, headers={"Range": trials.test_queue.PROBE})
                probe = client.getresponse()
                self.assertEqual(probe.read(), data[:1])
                client.request("GET", trials.PATH, headers={
                    "Range": f"bytes=0-{len(data) - 1}", "If-Range": probe.headers["ETag"],
                })
                self.assertEqual(client.getresponse().read(), data)
            finally:
                client.close()
            self.assertEqual(sleep.call_args_list, [call(0.16)])
            stats = trials.request_stats(self, [origin], case, 0, allow_early_finish=False)
            self.assertEqual(stats["request_count"], 2)
            self.assertEqual(stats["extra_bytes"], 1)
            self.assertEqual(stats["data_requests"], 1)


if __name__ == "__main__":
    unittest.main(verbosity=2)
