"""bench/lib/leak.py: leak gate evaluation and formatting.

Implements the compositor video-memory budget from PLANO.md:
  - Compositor-only VRAM (`drm-total-vram` - `drm-shared-vram`) at rest:
      <= 4 * sum(screen_w * screen_h * 4) + 40 MiB
    and must return within budget within 2 s after 100 repetitions with all test
    windows closed, with no monotonic growth across repetition checkpoints/blocks.
  - When the VM draws via virtio-gpu / software and does not expose
    `drm-total-vram` in `/proc/<pid>/fdinfo`, falls back to live GPU textures
    from `virtio_gpu_cmd_queue` ftrace (same method as F2's `tiling/vaza.sh`)
    and explicitly records that in the result.
  - Also checks process VmRSS for both `lume-comp` and `lume-bar`.
"""

MIB = 1024 * 1024

# Margins calibrated against F2's known bad (comp-junto3: ~201 leaked textures)
# vs known good (comp-vaza1 / 193c8c8: ~14 stable textures).
MAX_IDLE_LIVE_TEXTURES_DELTA = 30
MAX_GROWTH_50_TO_100_TEXTURES = 20
MAX_BLOCK_GROWTH_TEXTURES = 20
MAX_VRAM_GROWTH_MB = 8.0
MAX_COMP_RSS_DELTA_MB = 45.0
MAX_BAR_RSS_DELTA_MB = 30.0
MAX_RSS_GROWTH_50_TO_100_MB = 15.0


def compute_vram_budget_bytes(outputs: list[dict]) -> int:
    """PLANO.md budget: 4 * sum(screen bytes) + 40 MiB."""
    screens_bytes = sum(int(o.get("width", 0)) * int(o.get("height", 0)) * 4 for o in outputs)
    return 4 * screens_bytes + 40 * MIB


def evaluate_leak(raw: dict, outputs: list[dict], panics: dict[str, int] | None = None) -> dict:
    """Evaluate raw leak checkpoints and return a structured pass/fail verdict."""
    reasons: list[str] = []
    panics = panics or {}
    if sum(panics.values()) > 0:
        reasons.append(f"panics detected: {panics}")

    budget_bytes = compute_vram_budget_bytes(outputs)
    budget_mb = round(budget_bytes / MIB, 2)

    before = raw.get("before", {})
    after = raw.get("after_idle_2s", {})
    cp50 = raw.get("at_50_resizes", {})
    cp100 = raw.get("at_100_resizes", {})
    blocks = raw.get("blocks", [])  # optional 3-block checkpoints

    vram_available = bool(raw.get("drm_vram_available", False))
    textures_available = bool(raw.get("virtio_textures_available", False))

    if vram_available:
        gpu_method = "drm_fdinfo_vram"
        gpu_note = "Measured compositor-only VRAM (drm-total-vram - drm-shared-vram) via /proc/<pid>/fdinfo."
        after_vram = int(after.get("comp_only_vram_bytes", 0))
        vram_50 = int(cp50.get("comp_only_vram_bytes", 0))
        vram_100 = int(cp100.get("comp_only_vram_bytes", 0))
        if after_vram > budget_bytes:
            reasons.append(
                f"compositor VRAM after 2s idle ({after_vram / MIB:.1f} MiB) exceeds budget ({budget_mb:.1f} MiB)"
            )
        growth_50_100_mb = (vram_100 - vram_50) / MIB
        if growth_50_100_mb > MAX_VRAM_GROWTH_MB:
            reasons.append(
                f"compositor VRAM grew from 50 to 100 resizes (+{growth_50_100_mb:.1f} MiB > {MAX_VRAM_GROWTH_MB:.1f} MiB)"
            )
        if len(blocks) >= 3:
            bvals = [int(b.get("comp_only_vram_bytes", 0)) for b in blocks]
            if bvals[0] < bvals[1] < bvals[2] and (bvals[2] - bvals[0]) / MIB > MAX_VRAM_GROWTH_MB:
                reasons.append(
                    f"compositor VRAM grew monotonically across 3 blocks: {[round(x / MIB, 1) for x in bvals]} MiB"
                )
    elif textures_available:
        gpu_method = "virtio_gpu_live_textures"
        gpu_note = (
            "VM virtio-gpu/software renderer does not expose drm-total-vram in /proc/<pid>/fdinfo; "
            "using kernel virtio_gpu_cmd_queue live texture count (created - destroyed, same method as F2 vaza.sh)."
        )
        tex_after = int(after.get("live_textures_delta", 0))
        tex_50 = int(cp50.get("live_textures_delta", 0))
        tex_100 = int(cp100.get("live_textures_delta", 0))
        if tex_after > MAX_IDLE_LIVE_TEXTURES_DELTA:
            reasons.append(
                f"live GPU textures left after closing all windows + 2s idle: +{tex_after} "
                f"(max allowed +{MAX_IDLE_LIVE_TEXTURES_DELTA})"
            )
        tex_growth = tex_100 - tex_50
        if tex_growth > MAX_GROWTH_50_TO_100_TEXTURES:
            reasons.append(
                f"live GPU textures grew from 50 to 100 resizes: +{tex_50} -> +{tex_100} "
                f"(+{tex_growth} > +{MAX_GROWTH_50_TO_100_TEXTURES})"
            )
        if len(blocks) >= 3:
            bvals = [int(b.get("live_textures_delta", 0)) for b in blocks]
            if bvals[0] < bvals[1] < bvals[2] and (bvals[2] - bvals[0]) > MAX_BLOCK_GROWTH_TEXTURES:
                reasons.append(f"live GPU textures grew across 3 blocks: {bvals}")
    else:
        gpu_method = "unavailable"
        gpu_note = "Neither drm-total-vram fdinfo nor virtio_gpu kernel ftrace was available."
        reasons.append("no GPU memory or live-texture counter available (no_data)")

    # Common process RAM (VmRSS) check for compositor and bar.
    comp_rss_before = float(before.get("comp_rss_mb", 0.0))
    comp_rss_after = float(after.get("comp_rss_mb", 0.0))
    comp_rss_50 = float(cp50.get("comp_rss_mb", 0.0))
    comp_rss_100 = float(cp100.get("comp_rss_mb", 0.0))
    comp_rss_delta = round(comp_rss_after - comp_rss_before, 2)
    comp_rss_growth = round(comp_rss_100 - comp_rss_50, 2)

    bar_rss_before = float(before.get("bar_rss_mb", 0.0))
    bar_rss_after = float(after.get("bar_rss_mb", 0.0))
    bar_rss_delta = round(bar_rss_after - bar_rss_before, 2)

    if comp_rss_delta > MAX_COMP_RSS_DELTA_MB:
        reasons.append(
            f"lume-comp VmRSS delta after 2s idle is +{comp_rss_delta:.1f} MiB (> +{MAX_COMP_RSS_DELTA_MB:.1f} MiB)"
        )
    if comp_rss_growth > MAX_RSS_GROWTH_50_TO_100_MB:
        reasons.append(
            f"lume-comp VmRSS grew from 50 to 100 resizes (+{comp_rss_growth:.1f} MiB > +{MAX_RSS_GROWTH_50_TO_100_MB:.1f} MiB)"
        )
    if bar_rss_delta > MAX_BAR_RSS_DELTA_MB:
        reasons.append(
            f"lume-bar VmRSS delta after 2s idle is +{bar_rss_delta:.1f} MiB (> +{MAX_BAR_RSS_DELTA_MB:.1f} MiB)"
        )

    passed = len(reasons) == 0
    return {
        "passed": passed,
        "verdict": "pass" if passed else ("no_data" if gpu_method == "unavailable" else "fail"),
        "reasons": reasons,
        "gpu_memory_method": gpu_method,
        "gpu_memory_note": gpu_note,
        "vram_budget_bytes": budget_bytes,
        "vram_budget_mb": budget_mb,
        "summary": {
            "live_textures_at_50": cp50.get("live_textures_delta"),
            "live_textures_at_100": cp100.get("live_textures_delta"),
            "live_textures_after_idle_2s": after.get("live_textures_delta"),
            "comp_vram_before_mb": round(before.get("comp_only_vram_bytes", 0) / MIB, 2) if vram_available else None,
            "comp_vram_after_mb": round(after.get("comp_only_vram_bytes", 0) / MIB, 2) if vram_available else None,
            "comp_rss_before_mb": round(comp_rss_before, 2),
            "comp_rss_after_mb": round(comp_rss_after, 2),
            "comp_rss_delta_mb": comp_rss_delta,
            "comp_rss_growth_50_100_mb": comp_rss_growth,
            "bar_rss_before_mb": round(bar_rss_before, 2),
            "bar_rss_after_mb": round(bar_rss_after, 2),
            "bar_rss_delta_mb": bar_rss_delta,
        },
        "raw": raw,
    }


def format_leak_report(result: dict) -> str:
    ev = result.get("leak", result)
    s = ev["summary"]
    status = "PASS (aprovado)" if ev["passed"] else f"FAIL ({ev['verdict']} / reprovado)"
    lines = [
        f"LEAK GATE: {status}",
        f"Method: {ev['gpu_memory_method']} — {ev['gpu_memory_note']}",
        f"VRAM budget (4 * screens + 40 MiB): {ev['vram_budget_mb']:.1f} MiB",
        (
            f"Live GPU textures: at_50={s['live_textures_at_50']}  "
            f"at_100={s['live_textures_at_100']}  after_idle_2s={s['live_textures_after_idle_2s']}"
        ),
        (
            f"lume-comp VmRSS: before={s['comp_rss_before_mb']:.1f} MiB -> after={s['comp_rss_after_mb']:.1f} MiB "
            f"(delta {s['comp_rss_delta_mb']:+.1f} MiB, 50->100 {s['comp_rss_growth_50_100_mb']:+.1f} MiB)"
        ),
        (
            f"lume-bar  VmRSS: before={s['bar_rss_before_mb']:.1f} MiB -> after={s['bar_rss_after_mb']:.1f} MiB "
            f"(delta {s['bar_rss_delta_mb']:+.1f} MiB)"
        ),
    ]
    if s["comp_vram_after_mb"] is not None:
        lines.append(
            f"lume-comp VRAM (drm-total - drm-shared): before={s['comp_vram_before_mb']:.1f} MiB -> "
            f"after={s['comp_vram_after_mb']:.1f} MiB (budget {ev['vram_budget_mb']:.1f} MiB)"
        )
    if ev["reasons"]:
        lines.append("Failure reasons:")
        for r in ev["reasons"]:
            lines.append(f"  - {r}")
    return "\n".join(lines)
