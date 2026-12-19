# LumeOS Automated Fluidity Bench (`bench/`)

Self-contained benchmark suite, noise-aware A/B gate, real-session freeze recorder, and multi-host remote build runner. Zero hardcoded `/tmp/lume-bench` paths.

> **Important (virtual GPU caveat):** `lumeos-dev` runs on a virtual GPU (`virtio`/`QEMU`). This bench catches **stutters, frame pacing drops, edge jitter, input-to-first-frame latency, exposed fill-color pixels, CPU-per-frame regressions, and panics**. It does **not** measure real shader/blur weight on Gabriel's physical GPU — validate GPU load separately on the real machine with read-only tools.

## 1. Run all scenes (`bench/run`)

```bash
bench/run <lume-bar-bin> <lume-comp-bin> [--launcher <bin>] [--out run.json] [--out-dir dir/] [--scenes dock,tiling]
```

Acquires the shared VM lock (`/tmp/lume-vm.lock`, compatible with `vm.sh`), configures the VM with Gabriel's dual screens (**1920x1200 @ scale 1.0** + **3840x2160 @ scale 1.5**), runs 9 scenes, and always restores the VM on exit:

- `dock` · `island` · `popover` · `launcher` (open + fast scroll) · `tiling` · `drag` · `resize_fast` · `resize_chromium` · `workspace_switch`

Each scene emits a JSON object (and `<out-dir>/<scene>.json` with `--out-dir`) containing:
`frames`, `late_frames`, `worst_frame_ms`, `cpu_ms_per_frame` (per process + `total`), `jitter` (`mean_px`, `p95_px`, `max_px`, `reversals`), `input_to_first_frame_ms`, and `fill_color_pixels` (`max_frame_px`, `total_px`, `frames_with_fill`).

## 2. Compare two versions (`bench/compare`)

```bash
bench/compare <base> <new> [-n 3] [--scenes ...] [--out diff.json]
```

`<base>` and `<new>` can each be a directory containing `lume-bar` + `lume-comp` (e.g., `~/.local/share/lume-fluido/antes` and `novo`) or `bar_bin:comp_bin[:launcher_bin]`. Runs alternating counterbalanced pairs (`AB, BA, AB`), measures per-metric noise, prints `better` / `same` / `worse` per scene, and exits `1` **only** when a scene regresses beyond noise (or adds a panic).

## 3. Real-session "froze right now" recorder (`bench/freeze-recorder`)

Read-only ring buffer keeping the last 20 s of compositor frame stats, per-process CPU/runqueue wait, and GPU load **purely in RAM** (zero disk writes until triggered):

```bash
bench/freeze-recorder daemon                     # run in session background
bench/freeze-recorder dump "dragged chromium"    # bind this command to a shortcut -> prints saved JSON path
bench/freeze-recorder status                     # check daemon & buffer occupancy
bench/freeze-recorder stop                       # clean shutdown
```

Dumps are saved atomically to `~/.local/state/lume-bench/freezes/freeze-YYYYMMDD-HHMMSS.json`. Sending `SIGUSR1` to the daemon also triggers a dump.

## 4. Multi-machine remote build (`bench/lume-remote`)

```bash
bench/lume-remote --list
bench/lume-remote [--dry-run] <colab|magalu|custom> <worktree> <cargo args...>
```

Each machine has its own queue lock (`/tmp/lume-remote-<host>.lock`) so `colab` and `magalu` never block each other. `dummy` and local machines are permanently blocked. Built-in `magalu` defaults to `ssh lume-build`, `/home/ubuntu/lume`, and `CARGO_BUILD_JOBS=8` (overridable via `~/.config/lume-remote/hosts.conf` or `LUME_MAGALU_{SSH,BASE,JOBS}`). Release binaries return to `<worktree>/.remote-out/`.
