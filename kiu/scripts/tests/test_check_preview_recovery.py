"""Unit tests for kiu/scripts/check_preview_recovery.py."""

from __future__ import annotations

import subprocess
import sys
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent.parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import check_preview_recovery as cpr  # noqa: E402


def make_runner(responses: dict[str, tuple[int, str, str]]):
    calls: list[tuple[list[str], dict[str, str]]] = []

    def runner(cmd, cwd=None, env=None, capture_output=True, text=True, check=False):
        calls.append((list(cmd), dict(env or {})))
        key = " ".join(cmd)
        for pattern, (rc, stdout, stderr) in responses.items():
            if pattern in key:
                return subprocess.CompletedProcess(cmd, rc, stdout=stdout, stderr=stderr)
        return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

    return runner, calls


class CheckPreviewRecoveryTests(unittest.TestCase):
    def test_cpu_only_default_skips_hardware_and_passes(self) -> None:
        runner, calls = make_runner({})
        summary = cpr.run_checks(strict_gpu=False, cwd=Path("/tmp"), runner=runner, base_env={})
        self.assertTrue(summary.ok)
        self.assertEqual(len(calls), 2)
        self.assertEqual(len(summary.skipped_hardware), 3)
        self.assertEqual(len(summary.failed), 0)
        rendered = cpr.format_summary(summary)
        self.assertIn("mode: cpu-only", rendered)
        self.assertIn("skipped hardware cases (3):", rendered)
        self.assertIn("failed commands (0): none", rendered)

    def test_strict_gpu_sets_env_runs_all_checks_and_extracts_device(self) -> None:
        runner, calls = make_runner(
            {
                "verify_lifecycle": (
                    0,
                    "device: AMD Radeon RX 6600 (RADV NAVI23)\nreload-pressure x25: OK\n",
                    "",
                )
            }
        )
        summary = cpr.run_checks(strict_gpu=True, cwd=Path("/tmp"), runner=runner, base_env={})
        self.assertTrue(summary.ok)
        self.assertEqual(len(calls), 5)
        self.assertEqual(len(summary.skipped_hardware), 0)
        self.assertEqual(summary.device, "AMD Radeon RX 6600 (RADV NAVI23)")
        gpu_envs = [env for cmd, env in calls if "kiu-renderer" in cmd and "--skip" not in cmd]
        self.assertEqual(len(gpu_envs), 3)
        for env in gpu_envs:
            self.assertEqual(env.get("KIU_RENDERER_REQUIRE_GPU"), "1")

    def test_cpu_failure_propagates_nonzero_and_lists_failed_command(self) -> None:
        runner, _ = make_runner(
            {
                "present::tests::": (101, "", "test failed"),
            }
        )
        summary = cpr.run_checks(strict_gpu=False, cwd=Path("/tmp"), runner=runner, base_env={})
        self.assertFalse(summary.ok)
        self.assertEqual(len(summary.failed), 1)
        self.assertEqual(summary.failed[0].name, "presentation-policy-cpu-tests")
        rendered = cpr.format_summary(summary)
        self.assertIn("failed commands (1):", rendered)
        self.assertIn("presentation-policy-cpu-tests", rendered)

    def test_strict_gpu_missing_device_returns_failure(self) -> None:
        runner, _ = make_runner(
            {
                "verify_lifecycle": (
                    1,
                    "device: unavailable (no Vulkan device)\n",
                    "Error: strict GPU mode failed",
                ),
                "-p kiu-renderer": (101, "", "Vulkan device unavailable"),
            }
        )
        summary = cpr.run_checks(strict_gpu=True, cwd=Path("/tmp"), runner=runner, base_env={})
        self.assertFalse(summary.ok)
        self.assertIsNone(summary.device)
        self.assertGreaterEqual(len(summary.failed), 2)
        rendered = cpr.format_summary(summary)
        self.assertIn("device: unavailable", rendered)
        self.assertIn("failed commands", rendered)


if __name__ == "__main__":
    unittest.main()
