#!/usr/bin/env python3
"""Repeatable native renderer benchmark suite and regression comparison tool.

Runs deterministic saved-state workloads through `kiutrace live` (headless) or
`UprisingHack` (live windowed), saves machine-readable JSON reports, verifies
workload representativeness (draws, meshes, screenshots), and compares against
previous baselines to flag CPU/GPU/frame-pacing regressions.

Usage (from `kiu/`):
    python3 scripts/bench_native.py run --suite quick --out trace/bench/baseline
    python3 scripts/bench_native.py run --suite full --out trace/bench/rx6600-full
    python3 scripts/bench_native.py compare trace/bench/base/suite.json trace/bench/new/suite.json
"""

from __future__ import annotations

import argparse
import json
import os
import platform
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any


REPO_ROOT = Path(__file__).resolve().parents[2]
KIU_DIR = REPO_ROOT / "kiu"
DEFAULT_CCI = KIU_DIR / "dumps" / "kiu.cci"
DEFAULT_KIUTRACE = REPO_ROOT / "target" / "release" / "kiutrace"
DEFAULT_RECOMP_LIB = (
    KIU_DIR
    / "trace"
    / "reconstruction"
    / "compiled-test"
    / "data"
    / "3dsrecomp"
    / "0004000000030100.so"
)


@dataclass(frozen=True)
class Workload:
    name: str
    description: str
    state_rel: str
    category: str
    default_frames: int = 330
    warmup_frames: int = 30
    expect_3d_draws: bool = True


WORKLOADS: dict[str, Workload] = {
    "ch1_air": Workload(
        name="ch1_air",
        description="Chapter 1 Air Battle — flight over river/town with enemies, water, bloom",
        state_rel="trace/reconstruction/ch1-playthrough/3.state",
        category="air_combat_water",
        default_frames=330,
        warmup_frames=30,
    ),
    "ch1_air_large": Workload(
        name="ch1_air_large",
        description="Chapter 1 Early Air Battle — large environment vista",
        state_rel="trace/reconstruction/ch1-playthrough/2.state",
        category="large_environment",
        default_frames=330,
        warmup_frames=30,
    ),
    "ch1_land": Workload(
        name="ch1_land",
        description="Chapter 1 Land Battle — busy ground combat with multiple enemies",
        state_rel="trace/reconstruction/ch1-playthrough/6.state",
        category="land_combat_busy",
        default_frames=330,
        warmup_frames=30,
    ),
    "ch1_boss": Workload(
        name="ch1_boss",
        description="Chapter 1 Boss (Twinbellows) — particle/flame-heavy arena combat",
        state_rel="trace/reconstruction/ch1-playthrough/8.state",
        category="particle_heavy_boss",
        default_frames=330,
        warmup_frames=30,
    ),
    "ch1_transition": Workload(
        name="ch1_transition",
        description="Chapter 1 Air-to-Land transition and midstage loading",
        state_rel="trace/reconstruction/ch1-playthrough/transitiona.state",
        category="loading_transition",
        default_frames=330,
        warmup_frames=30,
        expect_3d_draws=False,
    ),
    "ch1_results": Workload(
        name="ch1_results",
        description="Chapter 1 Results — UI-heavy Scripted Menu",
        state_rel="trace/reconstruction/ch1-playthrough/results.state",
        category="ui_heavy_menu",
        default_frames=330,
        warmup_frames=30,
        expect_3d_draws=False,
    ),
    "menu_options": Workload(
        name="menu_options",
        description="Options / Categories Scripted Menu — UI-heavy flat/2D scene",
        state_rel="trace/pause-menu/categories-options.state",
        category="ui_heavy_menu",
        default_frames=330,
        warmup_frames=30,
        expect_3d_draws=False,
    ),
}


PRESETS: dict[str, dict[str, str]] = {
    "baseline": {},
    "af16": {"KIU_NATIVE_AF": "16"},
    "msaa4": {"KIU_NATIVE_AA": "4"},
    "msaa8": {"KIU_NATIVE_AA": "8"},
    "ssao": {"KIU_NATIVE_AO": "1.0"},
    "shadow_2048": {"KIU_NATIVE_SHADOWS": "2048"},
    "rt_shadows": {"KIU_NATIVE_SHADOWS": "rt"},
    "rt_reflections": {"KIU_NATIVE_RT_REFL": "1.0"},
    "rt_combined": {"KIU_NATIVE_SHADOWS": "rt", "KIU_NATIVE_RT_REFL": "1.0"},
    "post": {
        "KIU_NATIVE_MOTION_BLUR": "1",
        "KIU_NATIVE_CHROMATIC_ABERRATION": "1",
        "KIU_NATIVE_FILM_GRAIN": "1",
    },
    "max_practical": {
        "KIU_NATIVE_AF": "16",
        "KIU_NATIVE_AA": "4",
        "KIU_NATIVE_AO": "1.0",
        "KIU_NATIVE_SHADOWS": "rt",
        "KIU_NATIVE_RT_REFL": "1.0",
        "KIU_NATIVE_MOTION_BLUR": "1",
        "KIU_NATIVE_CHROMATIC_ABERRATION": "1",
        "KIU_NATIVE_FILM_GRAIN": "1",
    },
}


@dataclass(frozen=True)
class BenchCase:
    workload: str
    preset: str
    scale: int
    top_only: bool
    frames: int | None = None
    warmup: int | None = None
    capture_screenshot: bool = False

    @property
    def case_id(self) -> str:
        screen = "top" if self.top_only else "both"
        return f"{self.workload}__{self.preset}__{self.scale}x__{screen}"


def build_suite(suite_name: str, frames_override: int | None = None, warmup_override: int | None = None) -> list[BenchCase]:
    def mk(workload: str, preset: str, scale: int, top_only: bool, screenshot: bool = False) -> BenchCase:
        return BenchCase(
            workload=workload,
            preset=preset,
            scale=scale,
            top_only=top_only,
            frames=frames_override,
            warmup=warmup_override,
            capture_screenshot=screenshot,
        )

    if suite_name == "verify":
        return [
            mk(name, "baseline", 2, False, screenshot=True)
            for name in WORKLOADS
            if (KIU_DIR / WORKLOADS[name].state_rel).exists()
        ]
    if suite_name == "quick":
        return [
            mk("ch1_air", "baseline", 4, True),
            mk("ch1_air", "baseline", 4, False),
            mk("ch1_land", "baseline", 4, True),
            mk("ch1_boss", "baseline", 4, True),
            mk("ch1_boss", "max_practical", 4, True),
            mk("ch1_transition", "baseline", 4, False),
            mk("ch1_results", "baseline", 4, False),
        ]
    if suite_name == "scaling":
        cases: list[BenchCase] = []
        for wl in ("ch1_air", "ch1_land", "ch1_boss"):
            for scale in (1, 2, 4, 8):
                cases.append(mk(wl, "baseline", scale, True))
        cases.append(mk("ch1_air", "baseline", 4, False))
        cases.append(mk("ch1_land", "baseline", 4, False))
        cases.append(mk("ch1_boss", "baseline", 4, False))
        return cases
    if suite_name == "features":
        cases = []
        for preset in PRESETS:
            cases.append(mk("ch1_land", preset, 4, True))
        for preset in ("baseline", "msaa4", "ssao", "rt_combined", "max_practical"):
            cases.append(mk("ch1_air", preset, 4, True))
            cases.append(mk("ch1_boss", preset, 4, True))
        return cases
    if suite_name == "full":
        cases = []
        # 1. All representative workloads at 4x baseline (both screens + top-only for combat)
        for wl in WORKLOADS:
            if not (KIU_DIR / WORKLOADS[wl].state_rel).exists():
                continue
            cases.append(mk(wl, "baseline", 4, False))
            if WORKLOADS[wl].expect_3d_draws:
                cases.append(mk(wl, "baseline", 4, True))
        # 2. Resolution scaling (1x, 2x, 8x; 4x already above) on core combat workloads
        for wl in ("ch1_air", "ch1_land", "ch1_boss"):
            for scale in (1, 2, 8):
                cases.append(mk(wl, "baseline", scale, True))
        # 3. Feature matrix at 4x top-only on ch1_land (full matrix) and key presets on ch1_air & ch1_boss
        for preset in PRESETS:
            if preset == "baseline":
                continue
            cases.append(mk("ch1_land", preset, 4, True))
        for preset in ("msaa4", "ssao", "shadow_2048", "rt_combined", "max_practical"):
            cases.append(mk("ch1_air", preset, 4, True))
            cases.append(mk("ch1_boss", preset, 4, True))
        return cases
    raise ValueError(f"Unknown suite: {suite_name}")


def host_metadata() -> dict[str, Any]:
    cpu_model = "unknown"
    try:
        for line in Path("/proc/cpuinfo").read_text().splitlines():
            if line.startswith("model name"):
                cpu_model = line.split(":", 1)[1].strip()
                break
    except OSError:
        pass
    git_rev = "unknown"
    try:
        git_rev = (
            subprocess.check_output(
                ["git", "rev-parse", "--short", "HEAD"], cwd=REPO_ROOT, text=True
            ).strip()
        )
    except Exception:
        pass
    load1, load5, load15 = (0.0, 0.0, 0.0)
    try:
        load1, load5, load15 = os.getloadavg()
    except OSError:
        pass
    return {
        "git_rev": git_rev,
        "cpu": cpu_model,
        "cpu_count": os.cpu_count(),
        "os": platform.platform(),
        "loadavg_start": [round(load1, 2), round(load5, 2), round(load15, 2)],
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    }


def run_case(
    case: BenchCase,
    out_dir: Path,
    kiutrace_bin: Path,
    cci_path: Path,
    recomp_lib: Path | None,
    write_csv: bool = False,
) -> dict[str, Any]:
    wl = WORKLOADS[case.workload]
    state_path = KIU_DIR / wl.state_rel
    if not state_path.exists():
        raise FileNotFoundError(f"Missing saved state: {state_path}")

    frames = case.frames if case.frames is not None else wl.default_frames
    warmup = case.warmup if case.warmup is not None else wl.warmup_frames
    if case.capture_screenshot:
        frames = min(frames, 12)
        warmup = min(warmup, 3)

    case_dir = out_dir / "cases" / case.case_id
    case_dir.mkdir(parents=True, exist_ok=True)
    json_path = case_dir / "result.json"
    csv_path = case_dir / "frames.csv"
    data_dir = case_dir / "data"
    data_dir.mkdir(exist_ok=True)
    script_path = case_dir / "run.seq"

    shot_arg = " shot" if case.capture_screenshot else ""

    script_path.write_text(
        f"load {state_path}\nlive {frames}{shot_arg}\n", encoding="utf-8"
    )

    env = os.environ.copy()
    # Clean any stale KIU_NATIVE_* overrides first.
    for key in list(env):
        if key.startswith(("KIU_NATIVE_", "KIU_BENCH_")):
            del env[key]
    env["KIUTRACE_SCALE"] = "1"
    env["KIUTRACE_DATA_DIR"] = str(data_dir)
    env["KIU_PREVIEW_SKIP_EMU_TOP"] = "1"
    if recomp_lib is not None and recomp_lib.exists():
        env["KIUTRACE_LIB"] = str(recomp_lib)
    env["KIU_NATIVE_SCALE"] = str(case.scale)
    env["KIU_NATIVE_TOP_ONLY"] = "1" if case.top_only else "0"
    env["KIU_BENCH_WORKLOAD"] = case.workload
    env["KIU_BENCH_WARMUP"] = str(warmup)
    env["KIU_BENCH_JSON"] = str(json_path)
    if write_csv:
        env["KIU_BENCH_CSV"] = str(csv_path)
    for k, v in PRESETS[case.preset].items():
        env[k] = v

    t0 = time.monotonic()
    proc = subprocess.run(
        [str(kiutrace_bin), str(cci_path), str(script_path), str(case_dir)],
        cwd=KIU_DIR,
        env=env,
        capture_output=True,
        text=True,
    )
    elapsed_s = time.monotonic() - t0
    (case_dir / "stdout.log").write_text(proc.stdout, encoding="utf-8")
    if proc.stderr:
        (case_dir / "stderr.log").write_text(proc.stderr, encoding="utf-8")
    if proc.returncode != 0 or not json_path.exists():
        raise RuntimeError(
            f"Case {case.case_id} failed (rc={proc.returncode}):\n{proc.stdout}\n{proc.stderr}"
        )

    result = json.loads(json_path.read_text(encoding="utf-8"))
    result["case_id"] = case.case_id
    result["preset"] = case.preset
    result["workload_category"] = wl.category
    result["workload_description"] = wl.description
    result["state_rel"] = wl.state_rel
    result["wall_seconds"] = round(elapsed_s, 3)

    # Clean up per-case data dir so we don't accumulate huge caches.
    shutil.rmtree(data_dir, ignore_errors=True)
    return result


def format_suite_markdown(suite_data: dict[str, Any]) -> str:
    host = suite_data["host"]
    lines = [
        f"# Native Renderer Benchmark Report — `{suite_data['suite']}`",
        "",
        f"- **Commit**: `{host['git_rev']}`",
        f"- **Timestamp (UTC)**: `{host['timestamp_utc']}`",
        f"- **CPU**: {host['cpu']} ({host['cpu_count']} threads)",
        f"- **OS**: {host['os']}",
    ]
    cases = suite_data["cases"]
    if cases:
        m0 = cases[0]["metadata"]
        lines.append(f"- **GPU**: {m0['device']}")
        lines.append(f"- **Driver**: {m0['driver']}")
    lines.extend(
        [
            "",
            "| Case | Res | Screens | Frame p50 / p95 (ms) | CPU exec p50 | CPU wait p50 | GPU top p50 / p95 | GPU bot p50 | Draws (opq/trn/flt/hud) | Bound |",
            "| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
        ]
    )
    for c in cases:
        m = c["metadata"]
        fp = c["frame_pacing"]["end_to_end"]
        ce = c["cpu_execution"]["total"]
        cw = c["cpu_waiting"]["total"]
        gt = c["gpu_top"]["total"]
        gb = c["gpu_bottom"]["total"]
        wc = c["workload_counters"]
        res = f"{m['top_resolution'][0]}x{m['top_resolution'][1]}"
        scr = "top" if m["top_only"] else "both"
        gb_str = f"{gb['p50_ms']:.3f}" if gb["samples"] > 0 else "—"
        draws = f"{wc['draws_opaque_mean']:.0f}/{wc['draws_translucent_mean']:.0f}/{wc['draws_filter_mean']:.0f}/{wc['draws_overlay_mean']:.0f}"
        lines.append(
            f"| `{c['case_id']}` | {res} | {scr} | {fp['p50_ms']:.2f} / {fp['p95_ms']:.2f} | {ce['p50_ms']:.2f} | {cw['p50_ms']:.2f} | {gt['p50_ms']:.3f} / {gt['p95_ms']:.3f} | {gb_str} | {draws} | {c['frame_pacing']['bottleneck']} |"
        )
    lines.append("")
    return "\n".join(lines)


@dataclass
class Regression:
    case_id: str
    metric: str
    baseline: float
    candidate: float
    delta_pct: float
    severity: str


def compare_suites(
    baseline: dict[str, Any],
    candidate: dict[str, Any],
    threshold_pct: float = 5.0,
    pass_threshold_pct: float = 10.0,
    min_delta_ms: float = 0.05,
) -> tuple[list[Regression], list[str]]:
    base_map = {c["case_id"]: c for c in baseline["cases"]}
    cand_map = {c["case_id"]: c for c in candidate["cases"]}
    regressions: list[Regression] = []
    report_lines: list[str] = [
        "# Benchmark Regression Comparison",
        "",
        f"- **Baseline**: `{baseline['host'].get('git_rev', '?')}` ({baseline['host'].get('timestamp_utc', '?')})",
        f"- **Candidate**: `{candidate['host'].get('git_rev', '?')}` ({candidate['host'].get('timestamp_utc', '?')})",
        f"- **Thresholds**: frame/CPU/GPU > +{threshold_pct:.1f}%, per-pass > +{pass_threshold_pct:.1f}% (min +{min_delta_ms:.2f} ms)",
        "",
        "| Case | Metric | Baseline (ms) | Candidate (ms) | Delta | Status |",
        "| --- | --- | ---: | ---: | ---: | --- |",
    ]

    for case_id in sorted(set(base_map) & set(cand_map)):
        b = base_map[case_id]
        c = cand_map[case_id]
        checks = [
            ("frame_p50", b["frame_pacing"]["end_to_end"]["p50_ms"], c["frame_pacing"]["end_to_end"]["p50_ms"], threshold_pct),
            ("frame_p95", b["frame_pacing"]["end_to_end"]["p95_ms"], c["frame_pacing"]["end_to_end"]["p95_ms"], threshold_pct),
            ("cpu_exec_p50", b["cpu_execution"]["total"]["p50_ms"], c["cpu_execution"]["total"]["p50_ms"], threshold_pct),
            ("gpu_top_p50", b["gpu_top"]["total"]["p50_ms"], c["gpu_top"]["total"]["p50_ms"], threshold_pct),
            ("gpu_top_p95", b["gpu_top"]["total"]["p95_ms"], c["gpu_top"]["total"]["p95_ms"], threshold_pct),
        ]
        if b["gpu_bottom"]["total"]["samples"] > 0 and c["gpu_bottom"]["total"]["samples"] > 0:
            checks.append(
                ("gpu_bot_p50", b["gpu_bottom"]["total"]["p50_ms"], c["gpu_bottom"]["total"]["p50_ms"], threshold_pct)
            )
        for pass_name, bp in b["gpu_top"]["passes"].items():
            cp = c["gpu_top"]["passes"].get(pass_name)
            if not bp["inactive"] and cp and not cp["inactive"]:
                checks.append((f"pass.{pass_name}.p50", bp["p50_ms"], cp["p50_ms"], pass_threshold_pct))

        for metric, bv, cv, thresh in checks:
            diff = cv - bv
            pct = (diff / bv * 100.0) if bv > 1e-6 else (100.0 if cv > min_delta_ms else 0.0)
            is_reg = diff >= min_delta_ms and pct >= thresh
            is_imp = diff <= -min_delta_ms and pct <= -thresh
            status = "REGRESSION" if is_reg else ("IMPROVED" if is_imp else "ok")
            if is_reg:
                regressions.append(
                    Regression(case_id, metric, bv, cv, pct, "regression")
                )
            if is_reg or is_imp or metric in ("frame_p50", "cpu_exec_p50", "gpu_top_p50"):
                report_lines.append(
                    f"| `{case_id}` | `{metric}` | {bv:.3f} | {cv:.3f} | {pct:+.1f}% ({diff:+.3f} ms) | **{status}** |"
                )

        # Report variance / stuttering / bound-class changes
        b_std = b["frame_pacing"]["stddev_ms"]
        c_std = c["frame_pacing"]["stddev_ms"]
        b_b = b["frame_pacing"]["bottleneck"]
        c_b = c["frame_pacing"]["bottleneck"]
        if b_b != c_b:
            report_lines.append(
                f"| `{case_id}` | `bottleneck` | {b_b} | {c_b} | — | shifted |"
            )
        if c_std > b_std * 1.25 and (c_std - b_std) > 0.5:
            report_lines.append(
                f"| `{case_id}` | `frame_stddev` | {b_std:.3f} | {c_std:.3f} | {(c_std - b_std)/max(b_std, 1e-6)*100:+.1f}% | variance |"
            )

    report_lines.append("")
    if regressions:
        report_lines.append(f"**{len(regressions)} regression(s) detected.**")
    else:
        report_lines.append("**No regressions detected.**")
    return regressions, report_lines


def main() -> int:
    parser = argparse.ArgumentParser(description="Native renderer benchmark and regression tool")
    sub = parser.add_subparsers(dest="cmd", required=True)

    run_p = sub.add_parser("run", help="Run a named benchmark suite")
    run_p.add_argument("--suite", choices=("verify", "quick", "scaling", "features", "full"), default="quick")
    run_p.add_argument("--out", type=Path, required=True)
    run_p.add_argument("--frames", type=int, default=None, help="Override total refreshes per case")
    run_p.add_argument("--warmup", type=int, default=None, help="Override warmup refreshes per case")
    run_p.add_argument("--csv", action="store_true", help="Also emit per-frame CSV per case")
    run_p.add_argument("--kiutrace", type=Path, default=DEFAULT_KIUTRACE)
    run_p.add_argument("--cci", type=Path, default=DEFAULT_CCI)
    run_p.add_argument("--recomp-lib", type=Path, default=DEFAULT_RECOMP_LIB)

    cmp_p = sub.add_parser("compare", help="Compare candidate suite.json against a baseline")
    cmp_p.add_argument("baseline", type=Path)
    cmp_p.add_argument("candidate", type=Path)
    cmp_p.add_argument("--threshold", type=float, default=5.0)
    cmp_p.add_argument("--pass-threshold", type=float, default=10.0)
    cmp_p.add_argument("--min-delta-ms", type=float, default=0.05)
    cmp_p.add_argument("--fail-on-regression", action="store_true")
    cmp_p.add_argument("--out", type=Path, default=None)

    args = parser.parse_args()

    if args.cmd == "run":
        cases = build_suite(args.suite, frames_override=args.frames, warmup_override=args.warmup)
        args.out.mkdir(parents=True, exist_ok=True)
        host = host_metadata()
        results: list[dict[str, Any]] = []
        print(f"Running suite '{args.suite}' ({len(cases)} cases) -> {args.out}")
        for idx, case in enumerate(cases, 1):
            print(f"[{idx}/{len(cases)}] {case.case_id} ...", flush=True)
            res = run_case(
                case,
                args.out,
                args.kiutrace,
                args.cci,
                args.recomp_lib,
                write_csv=args.csv,
            )
            gt = res["gpu_top"]["total"]
            ce = res["cpu_execution"]["total"]
            fp = res["frame_pacing"]["end_to_end"]
            print(
                f"    done in {res['wall_seconds']:.1f}s | frame p50={fp['p50_ms']:.2f}ms | cpu p50={ce['p50_ms']:.2f}ms | gpu_top p50={gt['p50_ms']:.3f}ms p95={gt['p95_ms']:.3f}ms ({res['frame_pacing']['bottleneck']})",
                flush=True,
            )
            results.append(res)

        suite_data = {
            "schema_version": 1,
            "suite": args.suite,
            "host": host,
            "cases": results,
        }
        suite_json = args.out / "suite.json"
        suite_json.write_text(json.dumps(suite_data, indent=2) + "\n", encoding="utf-8")
        report_md = args.out / "report.md"
        report_md.write_text(format_suite_markdown(suite_data), encoding="utf-8")
        print(f"\nSaved {suite_json} and {report_md}")
        return 0

    if args.cmd == "compare":
        baseline = json.loads(args.baseline.read_text(encoding="utf-8"))
        candidate = json.loads(args.candidate.read_text(encoding="utf-8"))
        regressions, lines = compare_suites(
            baseline,
            candidate,
            threshold_pct=args.threshold,
            pass_threshold_pct=args.pass_threshold,
            min_delta_ms=args.min_delta_ms,
        )
        text = "\n".join(lines) + "\n"
        print(text)
        if args.out is not None:
            args.out.parent.mkdir(parents=True, exist_ok=True)
            args.out.write_text(text, encoding="utf-8")
        if args.fail_on_regression and regressions:
            return 1
        return 0

    return 1


if __name__ == "__main__":
    sys.exit(main())
