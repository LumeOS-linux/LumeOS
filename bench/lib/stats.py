"""bench/lib/stats.py: noise-aware paired comparison for bench/compare.

Compares repeated alternating runs of `base` and `new`. Supports four verdicts:
  - better  (melhor)
  - same    (igual)     -> "no regression larger than the reported limit was seen"
  - worse   (pior)      -> fails gate (exit code 1)
  - no_data (sem dados) -> missing scene/metric, < 2 pairs, or mismatched sources;
                           never counts as passed (exit code 1)
"""

import math
import statistics
from dataclasses import dataclass

from .leak import evaluate_leak


@dataclass(frozen=True)
class MetricRule:
    key: str
    label: str
    unit: str
    abs_floor: float
    rel_floor: float
    higher_is_worse: bool = True
    needs_frame_stats: bool = False


# Core per-scene metrics evaluated for regression detection.
# Floors follow the cross-review contract:
#   - input_to_first_frame_ms: 17 ms (one 60 Hz frame)
#   - worst_frame_ms:          5 ms
#   - late_frames:             2 frames
#   - cpu_ms_per_frame:        15% relative (catches +20% CPU regressions cleanly)
METRIC_RULES: list[MetricRule] = [
    MetricRule("late_frames", "late", "f", abs_floor=2.0, rel_floor=0.20, needs_frame_stats=True),
    MetricRule("worst_frame_ms", "worst", "ms", abs_floor=5.0, rel_floor=0.15, needs_frame_stats=True),
    MetricRule("cpu_ms_per_frame.lume-comp", "comp_cpu/f", "ms", abs_floor=0.5, rel_floor=0.15, needs_frame_stats=True),
    MetricRule("cpu_ms_per_frame.lume-bar", "bar_cpu/f", "ms", abs_floor=0.4, rel_floor=0.15, needs_frame_stats=True),
    MetricRule("cpu_ms_per_frame.total", "cpu/f", "ms", abs_floor=0.7, rel_floor=0.15, needs_frame_stats=True),
    MetricRule("jitter.p95_px", "jitter95", "px", abs_floor=8.0, rel_floor=0.25),
    MetricRule("jitter.reversals", "rev", "", abs_floor=5.0, rel_floor=0.35),
    MetricRule("input_to_first_frame_ms", "lat", "ms", abs_floor=17.0, rel_floor=0.12),
    MetricRule("fill_color_pixels.max_frame_px", "fill", "px", abs_floor=3000.0, rel_floor=0.20),
]

# Two-sided 95% t-Student critical values (df = n - 1) so n=2 does not suffer
# false positives from coincidental 2-sample variance collapse, while n=3..6
# shrinks the noise margin sharply as t(n-1) / sqrt(n).
T_FACTOR_BY_N = {
    2: 12.71,
    3: 2.92,
    4: 2.35,
    5: 2.13,
    6: 2.02,
}


def t_factor_for(n: int) -> float:
    return T_FACTOR_BY_N.get(n, 1.96)


def extract_metric(scene_dict: dict, dotted_key: str) -> float | None:
    cur = scene_dict
    for part in dotted_key.split("."):
        if not isinstance(cur, dict) or part not in cur:
            return None
        cur = cur[part]
    if cur is None:
        return None
    return float(cur)


def sample_std(values: list[float]) -> float:
    if len(values) < 2:
        return 0.0
    return statistics.stdev(values)


def no_data_metric(
    rule: MetricRule,
    reason: str,
    base_vals: list[float],
    new_vals: list[float],
) -> dict:
    med_a = round(statistics.median(base_vals), 4) if base_vals else None
    med_b = round(statistics.median(new_vals), 4) if new_vals else None
    return {
        "metric": rule.key,
        "label": rule.label,
        "unit": rule.unit,
        "base_median": med_a,
        "new_median": med_b,
        "delta": None,
        "noise": None,
        "threshold": round(rule.abs_floor, 4),
        "base_samples": [round(x, 4) for x in base_vals],
        "new_samples": [round(x, 4) for x in new_vals],
        "verdict": "no_data",
        "reason": reason,
    }


def judge_metric(
    base_vals: list[float],
    new_vals: list[float],
    rule: MetricRule,
    expected_pairs: int,
) -> dict:
    """Judge one metric from paired lists base_vals and new_vals."""
    if expected_pairs < 2:
        return no_data_metric(rule, "insufficient_pairs", base_vals, new_vals)

    # Any asymmetry where one side has data and the other lost it is strictly no_data.
    if len(base_vals) > 0 and len(new_vals) < len(base_vals):
        return no_data_metric(rule, "missing_in_new", base_vals, new_vals)
    if len(new_vals) > 0 and len(base_vals) < len(new_vals):
        return no_data_metric(rule, "missing_in_base", base_vals, new_vals)

    n = min(len(base_vals), len(new_vals))
    if n < 2:
        return no_data_metric(rule, "insufficient_samples", base_vals, new_vals)

    a = base_vals[:n]
    b = new_vals[:n]
    med_a = statistics.median(a)
    med_b = statistics.median(b)
    diffs = [y - x for x, y in zip(a, b)]
    delta = statistics.median(diffs)

    sd_a = sample_std(a)
    sd_b = sample_std(b)
    sd_d = sample_std(diffs)
    noise = max(sd_a, sd_b, sd_d)

    # Paired standard error scales down as 1/sqrt(n) when repeats increase.
    se = max(sd_d, 0.5 * math.hypot(sd_a, sd_b)) / math.sqrt(n)
    noise_margin = t_factor_for(n) * se
    rel_limit = rule.rel_floor * max(abs(med_a), 1e-6)
    threshold = max(noise_margin, rule.abs_floor, rel_limit)

    # Directional consistency check: avoid single-run VM spikes flipping verdict.
    pos = sum(1 for d in diffs if d > 0)
    neg = sum(1 for d in diffs if d < 0)
    if n == 2:
        consistent_pos = pos == 2
        consistent_neg = neg == 2
    else:
        consistent_pos = pos >= n - 1 and min(diffs) > -0.5 * threshold
        consistent_neg = neg >= n - 1 and max(diffs) < 0.5 * threshold

    verdict = "same"
    if abs(delta) > threshold:
        if delta > 0 and consistent_pos:
            verdict = "worse" if rule.higher_is_worse else "better"
        elif delta < 0 and consistent_neg:
            verdict = "better" if rule.higher_is_worse else "worse"

    return {
        "metric": rule.key,
        "label": rule.label,
        "unit": rule.unit,
        "base_median": round(med_a, 4),
        "new_median": round(med_b, 4),
        "delta": round(delta, 4),
        "noise": round(noise, 4),
        "threshold": round(threshold, 4),
        "base_samples": [round(x, 4) for x in a],
        "new_samples": [round(x, 4) for x in b],
        "verdict": verdict,
    }


def _check_frame_stats_sources(base_scenes: list[dict], new_scenes: list[dict]) -> tuple[bool, str]:
    base_srcs = {s.get("frame_stats_source") for s in base_scenes if s.get("frame_stats_source") is not None}
    new_srcs = {s.get("frame_stats_source") for s in new_scenes if s.get("frame_stats_source") is not None}
    if not base_srcs and not new_srcs:
        return True, ""
    if base_srcs != new_srcs:
        return False, f"mismatched_frame_stats_source:base={sorted(base_srcs)},new={sorted(new_srcs)}"
    if len(base_srcs) > 1 or len(new_srcs) > 1:
        return False, f"mixed_frame_stats_source:{sorted(base_srcs | new_srcs)}"
    return True, ""


def compare_runs(base_runs: list[dict], new_runs: list[dict]) -> dict:
    """Compare a list of base run payloads against a list of new run payloads."""
    if not base_runs or not new_runs:
        raise ValueError("need at least one run for base and new")

    repeats = min(len(base_runs), len(new_runs))
    paired_base = base_runs[:repeats]
    paired_new = new_runs[:repeats]

    scene_names: list[str] = []
    for r in paired_base + paired_new:
        for s in r.get("scenes", {}):
            if s not in scene_names:
                scene_names.append(s)

    base_panics = sum(sum(r.get("panics", {}).values()) for r in paired_base)
    new_panics = sum(sum(r.get("panics", {}).values()) for r in paired_new)

    scenes_out = {}
    worse_scenes = []
    no_data_scenes = []
    better_scenes = []

    for scene in scene_names:
        base_scene_list = [r.get("scenes", {}).get(scene) for r in paired_base]
        new_scene_list = [r.get("scenes", {}).get(scene) for r in paired_new]
        base_present = [s for s in base_scene_list if isinstance(s, dict)]
        new_present = [s for s in new_scene_list if isinstance(s, dict)]

        if len(base_present) != repeats or len(new_present) != repeats:
            if len(base_present) > len(new_present):
                reason = "missing_in_new"
            elif len(new_present) > len(base_present):
                reason = "missing_in_base"
            else:
                reason = "missing_in_some_repeats"
            no_data_scenes.append(scene)
            scenes_out[scene] = {
                "verdict": "no_data",
                "reason": reason,
                "worse_metrics": [],
                "no_data_metrics": [reason],
                "better_metrics": [],
                "metrics": [],
            }
            continue

        if scene == "leak":
            # Leak scene is an absolute pass/fail memory gate evaluated per run.
            base_evals = [
                evaluate_leak(s["leak_raw"], rb.get("outputs", []), panics=rb.get("panics"))
                for s, rb in zip(base_present, paired_base)
                if isinstance(s.get("leak_raw"), dict)
            ]
            new_evals = [
                evaluate_leak(s["leak_raw"], rn.get("outputs", []), panics=rn.get("panics"))
                for s, rn in zip(new_present, paired_new)
                if isinstance(s.get("leak_raw"), dict)
            ]
            if len(base_evals) != repeats or len(new_evals) != repeats:
                verdict = "no_data"
                no_data_scenes.append(scene)
                reason = "missing_leak_raw"
            elif any(e["verdict"] == "no_data" for e in base_evals + new_evals):
                verdict = "no_data"
                no_data_scenes.append(scene)
                reason = "gpu_memory_counter_unavailable"
            else:
                base_ok = all(e["passed"] for e in base_evals)
                new_ok = all(e["passed"] for e in new_evals)
                if not new_ok:
                    verdict = "worse"
                    worse_scenes.append(scene)
                    reason = "; ".join(new_evals[-1]["reasons"])
                elif not base_ok and new_ok:
                    verdict = "better"
                    better_scenes.append(scene)
                    reason = "leak fixed"
                else:
                    verdict = "same"
                    reason = "both pass leak gate"
            scenes_out[scene] = {
                "verdict": verdict,
                "reason": reason,
                "worse_metrics": [reason] if verdict == "worse" else [],
                "no_data_metrics": [reason] if verdict == "no_data" else [],
                "better_metrics": [reason] if verdict == "better" else [],
                "metrics": [],
                "base_leak": base_evals[-1] if base_evals else None,
                "new_leak": new_evals[-1] if new_evals else None,
            }
            continue

        sources_ok, source_reason = _check_frame_stats_sources(base_present, new_present)

        metric_reports = []
        scene_worse = []
        scene_no_data = []
        scene_better = []

        for rule in METRIC_RULES:
            a_vals: list[float] = []
            b_vals: list[float] = []
            for sa, sb in zip(base_present, new_present):
                va = extract_metric(sa, rule.key)
                vb = extract_metric(sb, rule.key)
                if va is not None:
                    a_vals.append(va)
                if vb is not None:
                    b_vals.append(vb)

            if rule.needs_frame_stats and not sources_ok:
                rep = no_data_metric(rule, source_reason, a_vals, b_vals)
            else:
                rep = judge_metric(a_vals, b_vals, rule, expected_pairs=repeats)

            metric_reports.append(rep)
            if rep["verdict"] == "worse":
                scene_worse.append(rep)
            elif rep["verdict"] == "no_data":
                scene_no_data.append(rep)
            elif rep["verdict"] == "better":
                scene_better.append(rep)

        if scene_worse:
            verdict = "worse"
            worse_scenes.append(scene)
        elif scene_no_data:
            verdict = "no_data"
            no_data_scenes.append(scene)
        elif scene_better:
            verdict = "better"
            better_scenes.append(scene)
        else:
            verdict = "same"

        scenes_out[scene] = {
            "verdict": verdict,
            "worse_metrics": [m["label"] for m in scene_worse],
            "no_data_metrics": [f"{m['label']}({m.get('reason', 'no_data')})" for m in scene_no_data],
            "better_metrics": [m["label"] for m in scene_better],
            "metrics": metric_reports,
        }

    panic_regression = new_panics > base_panics
    if worse_scenes or panic_regression:
        overall = "worse"
    elif repeats < 2 or not scene_names or no_data_scenes:
        overall = "no_data"
    elif better_scenes:
        overall = "better"
    else:
        overall = "same"

    # Only `same` and `better` pass the gate; `worse` and `no_data` both fail.
    passed = overall in ("same", "better")

    vm_meta = None
    for r in paired_new + paired_base:
        if r.get("vm_meta"):
            vm_meta = r["vm_meta"]
            break

    return {
        "schema_version": 2,
        "repeats": repeats,
        "vm_meta": vm_meta,
        "overall": overall,
        "passed": passed,
        "panics": {"base": base_panics, "new": new_panics, "regression": panic_regression},
        "worse_scenes": worse_scenes,
        "no_data_scenes": no_data_scenes,
        "better_scenes": better_scenes,
        "scenes": scenes_out,
    }


def _fmt_metric_brief(m: dict) -> str:
    u = m.get("unit", "")
    if m["verdict"] == "no_data":
        return f"{m['label']}=NO_DATA({m.get('reason', '?')})"
    sign = "+" if (m["delta"] or 0.0) > 0 else ""
    if m["verdict"] in ("worse", "better"):
        return (
            f"{m['label']}: {m['base_median']:.1f}->{m['new_median']:.1f}{u} "
            f"({sign}{m['delta']:.1f}, limit={m['threshold']:.1f}{u})"
        )
    return f"{m['label']}={m['base_median']:.1f}/{m['new_median']:.1f}(≤{m['threshold']:.1f}{u})"


def format_compare_table(report: dict) -> str:
    pt_verdict = {
        "better": "melhor",
        "same": "igual",
        "worse": "pior",
        "no_data": "sem dados",
    }
    ov = report["overall"]
    lines = [
        f"Compare ({report['repeats']} alternating pairs) -> overall: {ov} ({pt_verdict[ov]}) "
        f"| passed={report['passed']} | panics: base={report['panics']['base']} new={report['panics']['new']}",
        "Legend: metric=base/new(≤limit) — 'igual' means no regression larger than the shown limit.",
    ]
    hdr = f"{'SCENE':16} {'VERDICT':19} {'LIMITS & DETAILS'}"
    lines.append(hdr)
    lines.append("-" * 100)
    for scene, info in report["scenes"].items():
        v = info["verdict"]
        label = f"{v} ({pt_verdict[v]})"
        metrics = info.get("metrics", [])
        if not metrics:
            detail = info.get("reason", "no_data")
        else:
            flagged = [m for m in metrics if m["verdict"] != "same"]
            if flagged:
                detail = "; ".join(_fmt_metric_brief(m) for m in flagged)
            else:
                detail = " ".join(_fmt_metric_brief(m) for m in metrics)
        lines.append(f"{scene:16} {label:19} {detail}")
    return "\n".join(lines)
