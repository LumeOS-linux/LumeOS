"""bench/lib/stats.py: noise-aware paired comparison for bench/compare.

Compares repeated alternating runs of `base` and `new`. Each metric is judged
better / same / worse only when the paired shift exceeds both the measured
within-version noise and a practical significance floor, with directional
consistency across repeats.
"""

import math
import statistics
from dataclasses import dataclass


@dataclass(frozen=True)
class MetricRule:
    key: str
    label: str
    abs_floor: float
    rel_floor: float
    noise_k: float = 2.5
    higher_is_worse: bool = True


# Core per-scene metrics evaluated for regression detection.
# Floors are calibrated to avoid false positives on virtualized GPU noise while
# catching genuine regressions cleanly.
METRIC_RULES: list[MetricRule] = [
    MetricRule("late_frames", "late", abs_floor=4.0, rel_floor=0.30, noise_k=2.5),
    MetricRule("worst_frame_ms", "worst_ms", abs_floor=10.0, rel_floor=0.25, noise_k=2.5),
    MetricRule("cpu_ms_per_frame.lume-comp", "comp_cpu/f", abs_floor=1.0, rel_floor=0.15, noise_k=2.5),
    MetricRule("cpu_ms_per_frame.lume-bar", "bar_cpu/f", abs_floor=0.8, rel_floor=0.15, noise_k=2.5),
    MetricRule("cpu_ms_per_frame.total", "tot_cpu/f", abs_floor=1.5, rel_floor=0.15, noise_k=2.5),
    MetricRule("jitter.p95_px", "jitter_p95", abs_floor=10.0, rel_floor=0.30, noise_k=2.5),
    MetricRule("jitter.reversals", "reversals", abs_floor=6.0, rel_floor=0.40, noise_k=2.5),
    MetricRule("input_to_first_frame_ms", "latency_ms", abs_floor=45.0, rel_floor=0.35, noise_k=2.5),
    MetricRule("fill_color_pixels.max_frame_px", "fill_max_px", abs_floor=5000.0, rel_floor=0.25, noise_k=2.5),
]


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


def judge_metric(base_vals: list[float], new_vals: list[float], rule: MetricRule) -> dict:
    """Judge one metric from paired lists base_vals and new_vals."""
    n = min(len(base_vals), len(new_vals))
    a = base_vals[:n]
    b = new_vals[:n]
    if n == 0:
        return {"verdict": "same", "reason": "no_data"}

    med_a = statistics.median(a)
    med_b = statistics.median(b)
    diffs = [y - x for x, y in zip(a, b)]
    delta = statistics.median(diffs)

    sd_a = sample_std(a)
    sd_b = sample_std(b)
    sd_d = sample_std(diffs)
    noise = max(sd_a, sd_b, sd_d)

    # Combined noise + practical significance threshold.
    rel_limit = rule.rel_floor * max(abs(med_a), 1e-6)
    threshold = max(rule.noise_k * noise, rule.abs_floor, rel_limit)

    # Directional consistency check: prevent a single outlier repeat from tripping.
    # With fewer than 2 paired samples we cannot estimate variance; refuse to flag noise.
    if n < 2:
        return {
            "metric": rule.key,
            "label": rule.label,
            "base_median": round(med_a, 4),
            "new_median": round(med_b, 4),
            "delta": round(delta, 4),
            "noise": 0.0,
            "threshold": round(threshold, 4),
            "base_samples": [round(x, 4) for x in a],
            "new_samples": [round(x, 4) for x in b],
            "verdict": "same",
            "reason": "insufficient_samples",
        }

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
        "base_median": round(med_a, 4),
        "new_median": round(med_b, 4),
        "delta": round(delta, 4),
        "noise": round(noise, 4),
        "threshold": round(threshold, 4),
        "base_samples": [round(x, 4) for x in a],
        "new_samples": [round(x, 4) for x in b],
        "verdict": verdict,
    }


def compare_runs(base_runs: list[dict], new_runs: list[dict]) -> dict:
    """Compare a list of base run payloads against a list of new run payloads."""
    if not base_runs or not new_runs:
        raise ValueError("need at least one run for base and new")

    scene_names = list(base_runs[0].get("scenes", {}).keys())
    for r in base_runs + new_runs:
        for s in r.get("scenes", {}):
            if s not in scene_names:
                scene_names.append(s)

    base_panics = sum(sum(r.get("panics", {}).values()) for r in base_runs)
    new_panics = sum(sum(r.get("panics", {}).values()) for r in new_runs)

    scenes_out = {}
    overall = "same"
    worse_scenes = []
    better_scenes = []

    for scene in scene_names:
        metric_reports = []
        scene_worse = []
        scene_better = []
        for rule in METRIC_RULES:
            a_vals = []
            b_vals = []
            for rb, rn in zip(base_runs, new_runs):
                sa = rb.get("scenes", {}).get(scene)
                sb = rn.get("scenes", {}).get(scene)
                if not sa or not sb:
                    continue
                va = extract_metric(sa, rule.key)
                vb = extract_metric(sb, rule.key)
                if va is not None and vb is not None:
                    a_vals.append(va)
                    b_vals.append(vb)
            if not a_vals:
                continue
            rep = judge_metric(a_vals, b_vals, rule)
            metric_reports.append(rep)
            if rep["verdict"] == "worse":
                scene_worse.append(rep)
            elif rep["verdict"] == "better":
                scene_better.append(rep)

        if scene_worse:
            verdict = "worse"
            worse_scenes.append(scene)
        elif scene_better:
            verdict = "better"
            better_scenes.append(scene)
        else:
            verdict = "same"

        scenes_out[scene] = {
            "verdict": verdict,
            "worse_metrics": [m["label"] for m in scene_worse],
            "better_metrics": [m["label"] for m in scene_better],
            "metrics": metric_reports,
        }

    panic_regression = new_panics > base_panics
    if worse_scenes or panic_regression:
        overall = "worse"
    elif better_scenes:
        overall = "better"

    return {
        "schema_version": 1,
        "repeats": min(len(base_runs), len(new_runs)),
        "overall": overall,
        "passed": overall != "worse",
        "panics": {"base": base_panics, "new": new_panics, "regression": panic_regression},
        "worse_scenes": worse_scenes,
        "better_scenes": better_scenes,
        "scenes": scenes_out,
    }


def format_compare_table(report: dict) -> str:
    pt_verdict = {"better": "melhor", "same": "igual", "worse": "pior"}
    lines = []
    lines.append(
        f"Compare ({report['repeats']} alternating pairs) -> overall: {report['overall']} ({pt_verdict[report['overall']]}) "
        f"| panics: base={report['panics']['base']} new={report['panics']['new']}"
    )
    hdr = f"{'SCENE':16} {'VERDICT':14} {'DETAILS'}"
    lines.append(hdr)
    lines.append("-" * 78)
    for scene, info in report["scenes"].items():
        v = info["verdict"]
        label = f"{v} ({pt_verdict[v]})"
        notes = []
        for m in info["metrics"]:
            if m["verdict"] != "same":
                sign = "+" if m["delta"] > 0 else ""
                notes.append(
                    f"{m['label']}: {m['base_median']:.2f}->{m['new_median']:.2f} "
                    f"({sign}{m['delta']:.2f}, noise={m['noise']:.2f}, thr={m['threshold']:.2f})"
                )
        if not notes:
            # Show compact summary of key metrics within noise.
            by_k = {m["label"]: m for m in info["metrics"]}
            parts = []
            for k in ("worst_ms", "tot_cpu/f", "jitter_p95", "latency_ms", "fill_max_px"):
                if k in by_k:
                    m = by_k[k]
                    parts.append(f"{k}={m['base_median']:.1f}/{m['new_median']:.1f}±{m['noise']:.1f}")
            detail = " ".join(parts)
        else:
            detail = "; ".join(notes)
        lines.append(f"{scene:16} {label:14} {detail}")
    return "\n".join(lines)
