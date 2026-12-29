"""Unit tests for the native renderer benchmark suite & regression comparator."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import bench_native


def _make_case(
    case_id: str,
    frame_p50: float,
    frame_p95: float,
    cpu_p50: float,
    gpu_top_p50: float,
    gpu_top_p95: float,
    opaque_p50: float,
    overlays_p50: float,
    gpu_bot_p50: float = 0.0,
    stddev_ms: float = 0.5,
    bottleneck: str = "cpu_bound",
) -> dict:
    return {
        "case_id": case_id,
        "metadata": {
            "device": "Test GPU",
            "driver": "Vulkan 1.4",
            "top_resolution": [1600, 960],
            "top_only": gpu_bot_p50 == 0.0,
        },
        "frame_pacing": {
            "end_to_end": {"p50_ms": frame_p50, "p95_ms": frame_p95},
            "stddev_ms": stddev_ms,
            "bottleneck": bottleneck,
        },
        "cpu_execution": {"total": {"p50_ms": cpu_p50}},
        "cpu_waiting": {"total": {"p50_ms": 0.2}},
        "gpu_top": {
            "total": {"samples": 300, "p50_ms": gpu_top_p50, "p95_ms": gpu_top_p95},
            "passes": {
                "opaque": {"inactive": False, "p50_ms": opaque_p50},
                "overlays": {"inactive": False, "p50_ms": overlays_p50},
                "rt_apply": {"inactive": True, "p50_ms": 0.0},
            },
        },
        "gpu_bottom": {
            "total": {
                "samples": 300 if gpu_bot_p50 > 0.0 else 0,
                "p50_ms": gpu_bot_p50,
            }
        },
        "workload_counters": {
            "draws_opaque_mean": 45.0,
            "draws_translucent_mean": 0.0,
            "draws_filter_mean": 9.0,
            "draws_overlay_mean": 7.0,
        },
    }


class TestBenchNative(unittest.TestCase):
    def test_build_suites_have_unique_case_ids(self):
        for suite_name in ("quick", "scaling", "features", "full"):
            cases = bench_native.build_suite(suite_name)
            ids = [c.case_id for c in cases]
            self.assertGreater(len(ids), 0, suite_name)
            self.assertEqual(len(ids), len(set(ids)), f"duplicate case_id in {suite_name}")

    def test_compare_detects_gpu_and_pass_regressions(self):
        base = {
            "host": {"git_rev": "aaa", "timestamp_utc": "2026-12-28T00:00:00Z"},
            "cases": [
                _make_case("ch1_air__baseline__4x__both", 10.0, 12.0, 6.0, 2.7, 3.0, 1.7, 0.2, gpu_bot_p50=1.2)
            ],
        }
        cand = {
            "host": {"git_rev": "bbb", "timestamp_utc": "2026-12-28T01:00:00Z"},
            "cases": [
                _make_case("ch1_air__baseline__4x__both", 10.1, 12.1, 6.0, 3.1, 3.5, 2.1, 0.2, gpu_bot_p50=1.2)
            ],
        }
        regs, lines = bench_native.compare_suites(base, cand)
        metrics = {r.metric for r in regs}
        self.assertIn("gpu_top_p50", metrics)
        self.assertIn("gpu_top_p95", metrics)
        self.assertIn("pass.opaque.p50", metrics)
        self.assertNotIn("cpu_exec_p50", metrics)
        self.assertTrue(any("REGRESSION" in line for line in lines))

    def test_compare_flags_improvements_without_false_regressions(self):
        base = {
            "host": {"git_rev": "aaa", "timestamp_utc": "2026-12-28T00:00:00Z"},
            "cases": [
                _make_case("ch1_results__baseline__4x__both", 12.0, 14.0, 8.0, 4.2, 5.0, 2.3, 1.16, gpu_bot_p50=0.93)
            ],
        }
        cand = {
            "host": {"git_rev": "bbb", "timestamp_utc": "2026-12-28T01:00:00Z"},
            "cases": [
                _make_case("ch1_results__baseline__4x__both", 11.5, 13.5, 7.8, 3.4, 4.1, 2.3, 0.35, gpu_bot_p50=0.30)
            ],
        }
        regs, lines = bench_native.compare_suites(base, cand)
        self.assertEqual(regs, [])
        self.assertTrue(any("IMPROVED" in line for line in lines))


if __name__ == "__main__":
    unittest.main()
