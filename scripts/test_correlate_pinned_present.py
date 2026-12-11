"""Tests for pinned-viewer display-event correlation."""

import unittest
from decimal import Decimal

from scripts.correlate_pinned_present import correlate, read_trials


def trial(interval=100, include_interval=False):
    meta = f"PINTRACE meta cold 42 1000 1000{' ' + str(interval) if include_interval else ''}"
    lines = [meta]
    lines += [f"PINTRACE input cold {step} {step + 1} {1000 + step * interval}"
              for step in range(27)]
    lines += [
        "PINTRACE frame cold 0 1 1010 1012",
        "PINTRACE frame cold 0 1 1020 1022",
        f"PINTRACE frame cold 1 1 {1010 + interval} {1012 + interval}",
        f"PINTRACE frame cold 2 0 {1010 + 2 * interval} {1012 + 2 * interval}",
    ]
    lines += [f"PINTRACE frame cold {step} 0 {1010 + step * interval} {1012 + step * interval}"
              for step in range(3, 27)]
    return read_trials("\n".join(lines))["cold"]


def row(qpc, dropped="0", delay="5", pid="42"):
    return {"ProcessID": pid, "QPCTime": str(qpc), "SwapChainAddress": "one",
            "Dropped": dropped, "msUntilDisplayed": delay}


class CorrelationTests(unittest.TestCase):
    def test_dropped_and_unmatched_do_not_count_as_display(self):
        results, matches, _, _ = correlate(
            trial(), [row(1011, "1", "0"), row(1021), row(1211), row(1111, pid="99")]
        )
        self.assertEqual(results[:3], [Decimal(26), None, None])
        self.assertIsNone(matches[2])

    def test_late_and_ambiguous_presents_do_not_count(self):
        results, matches, _, _ = correlate(
            trial(), [row(1011), row(1012), row(1021, delay="100"), row(1111, delay="200")]
        )
        self.assertEqual(results[:2], [None, None])
        self.assertIsNone(matches[0])

    def test_recorded_interval_sets_deadline(self):
        for interval in (150, 200):
            with self.subTest(interval=interval):
                results, _, _, _ = correlate(
                    trial(interval, include_interval=True),
                    [row(1011, delay=str(interval - 12)), row(1021, delay=str(interval))],
                )
                self.assertEqual(results[0], Decimal(interval - 1))

    def test_actual_next_input_truncates_recorded_deadline(self):
        sample = trial(200, include_interval=True)
        sample[3][1] = (1, 2, 1150)
        results, _, _, _ = correlate(sample, [row(1011, delay="150")])
        self.assertIsNone(results[0])

    def test_invalid_recorded_interval_fails(self):
        with self.assertRaisesRegex(ValueError, "interval"):
            trial(0, include_interval=True)

    def test_incomplete_trial_fails(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            read_trials("PINTRACE meta cold 42 1000 1000\nPINTRACE input cold 0 1 1000")

    def test_incomplete_frames_fail(self):
        lines = ["PINTRACE meta cold 42 1000 1000"]
        lines += [f"PINTRACE input cold {step} {step + 1} {1000 + step * 100}"
                  for step in range(27)]
        with self.assertRaisesRegex(ValueError, "incomplete frames"):
            read_trials("\n".join(lines))

    def test_multiple_swapchains_fail(self):
        other = row(1021)
        other["SwapChainAddress"] = "two"
        with self.assertRaisesRegex(ValueError, "multiple swapchains"):
            correlate(trial(), [row(1011), other])


if __name__ == "__main__":
    unittest.main()
