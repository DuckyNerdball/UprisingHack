#!/usr/bin/env python3
"""Repeatable R5 preview recovery, input, presentation, and lifecycle verifier.

Defaults to CPU-only checks (explicitly listing skipped hardware Vulkan checks).
Pass ``--strict-gpu`` to require a usable Vulkan device and run the full GPU suite.
No private dumps, saves, captures, or network access are required.
"""

from __future__ import annotations

import argparse
import os
import re
import subprocess
import sys
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Callable, Sequence


@dataclass(frozen=True)
class CheckSpec:
    name: str
    command: tuple[str, ...]
    requires_gpu: bool = False
    extra_env: tuple[tuple[str, str], ...] = ()


@dataclass
class CheckResult:
    name: str
    command: tuple[str, ...]
    status: str  # "PASS", "FAIL", or "SKIPPED"
    elapsed_s: float = 0.0
    returncode: int = 0
    stdout: str = ""
    stderr: str = ""


@dataclass
class RunSummary:
    strict_gpu: bool
    device: str | None = None
    total_elapsed_s: float = 0.0
    results: list[CheckResult] = field(default_factory=list)

    @property
    def failed(self) -> list[CheckResult]:
        return [r for r in self.results if r.status == "FAIL"]

    @property
    def skipped_hardware(self) -> list[CheckResult]:
        return [r for r in self.results if r.status == "SKIPPED"]

    @property
    def ok(self) -> bool:
        return not self.failed


DEVICE_RE = re.compile(r"^(?:device|renderer):\s*(.+?)\s*$", re.MULTILINE)


def build_checks(strict_gpu: bool) -> list[CheckSpec]:
    """Builds the ordered list of verification checks."""
    checks = [
        CheckSpec(
            name="workspace-input-and-engine-tests",
            command=(
                "cargo",
                "test",
                "--locked",
                "--profile",
                "iter",
                "-p",
                "kiutrace",
                "-p",
                "kiu-adapter",
                "-p",
                "kiu-engine",
                "-p",
                "kiu-recon",
            ),
            requires_gpu=False,
        ),
        CheckSpec(
            name="presentation-policy-cpu-tests",
            command=(
                "cargo",
                "test",
                "--locked",
                "--profile",
                "iter",
                "-p",
                "kiu-renderer",
                "present::tests::",
                "--",
                "--skip",
                "vulkan_",
            ),
            requires_gpu=False,
        ),
        CheckSpec(
            name="strict-vulkan-renderer-tests",
            command=(
                "cargo",
                "test",
                "--locked",
                "--profile",
                "iter",
                "-p",
                "kiu-renderer",
            ),
            requires_gpu=True,
            extra_env=(("KIU_RENDERER_REQUIRE_GPU", "1"),),
        ),
        CheckSpec(
            name="strict-vulkan-verify-lifecycle-synthetic",
            command=(
                "cargo",
                "run",
                "--locked",
                "--profile",
                "iter",
                "-p",
                "kiu-renderer",
                "--example",
                "verify_lifecycle",
                "--",
                "--synthetic",
            ),
            requires_gpu=True,
            extra_env=(("KIU_RENDERER_REQUIRE_GPU", "1"),),
        ),
        CheckSpec(
            name="strict-vulkan-present-preview",
            command=(
                "cargo",
                "run",
                "--locked",
                "--profile",
                "iter",
                "-p",
                "kiu-renderer",
                "--example",
                "present_preview",
            ),
            requires_gpu=True,
            extra_env=(("KIU_RENDERER_REQUIRE_GPU", "1"),),
        ),
    ]
    return checks


def extract_device(output: str) -> str | None:
    match = DEVICE_RE.search(output)
    if not match:
        return None
    candidate = match.group(1).strip()
    if candidate.lower().startswith("unavailable"):
        return None
    return candidate


def default_kiu_dir() -> Path:
    return Path(__file__).resolve().parent.parent


def run_checks(
    strict_gpu: bool,
    cwd: Path | None = None,
    runner: Callable[..., subprocess.CompletedProcess[str]] = subprocess.run,
    base_env: dict[str, str] | None = None,
) -> RunSummary:
    work_dir = cwd if cwd is not None else default_kiu_dir()
    env_template = dict(os.environ if base_env is None else base_env)
    summary = RunSummary(strict_gpu=strict_gpu)
    started_all = time.monotonic()

    for spec in build_checks(strict_gpu):
        if spec.requires_gpu and not strict_gpu:
            summary.results.append(
                CheckResult(name=spec.name, command=spec.command, status="SKIPPED")
            )
            continue

        env = dict(env_template)
        for key, value in spec.extra_env:
            env[key] = value

        t0 = time.monotonic()
        completed = runner(
            list(spec.command),
            cwd=str(work_dir),
            env=env,
            capture_output=True,
            text=True,
            check=False,
        )
        elapsed = time.monotonic() - t0
        combined = f"{completed.stdout}\n{completed.stderr}"
        if summary.device is None:
            summary.device = extract_device(combined)

        status = "PASS" if completed.returncode == 0 else "FAIL"
        summary.results.append(
            CheckResult(
                name=spec.name,
                command=spec.command,
                status=status,
                elapsed_s=elapsed,
                returncode=completed.returncode,
                stdout=completed.stdout,
                stderr=completed.stderr,
            )
        )

    summary.total_elapsed_s = time.monotonic() - started_all
    return summary


def format_summary(summary: RunSummary) -> str:
    mode = "strict-gpu" if summary.strict_gpu else "cpu-only"
    device = summary.device or ("unavailable" if summary.strict_gpu else "not probed (cpu-only)")
    lines = [
        f"mode: {mode}",
        f"device: {device}",
        f"elapsed: {summary.total_elapsed_s:.2f}s",
    ]
    for result in summary.results:
        if result.status == "SKIPPED":
            lines.append(f"  [SKIPPED] {result.name} (hardware GPU check; pass --strict-gpu)")
        else:
            lines.append(
                f"  [{result.status}] {result.name} ({result.elapsed_s:.2f}s, rc={result.returncode})"
            )

    if summary.skipped_hardware:
        names = ", ".join(r.name for r in summary.skipped_hardware)
        lines.append(f"skipped hardware cases ({len(summary.skipped_hardware)}): {names}")
    else:
        lines.append("skipped hardware cases (0): none")

    if summary.failed:
        lines.append(f"failed commands ({len(summary.failed)}):")
        for fail in summary.failed:
            lines.append(f"  - {fail.name}: {' '.join(fail.command)} (rc={fail.returncode})")
    else:
        lines.append("failed commands (0): none")

    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run repeatable R5 preview recovery, input, presentation, and lifecycle checks."
    )
    parser.add_argument(
        "--strict-gpu",
        action="store_true",
        help="Require a Vulkan GPU (KIU_RENDERER_REQUIRE_GPU=1) and run hardware renderer checks.",
    )
    args = parser.parse_args(argv)
    summary = run_checks(strict_gpu=args.strict_gpu)
    print(format_summary(summary))
    return 0 if summary.ok else 1


if __name__ == "__main__":
    sys.exit(main())
