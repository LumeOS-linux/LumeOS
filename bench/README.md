# LumeOS Automated Fluidity Bench (`bench/`)

Self-contained benchmark suite, noise-aware A/B gate, low-overhead real-session freeze recorder, and multi-host remote build runner. Zero hardcoded `/tmp/lume-bench` paths.

> **Important (virtual GPU caveat):** `lumeos-dev` runs on a virtual GPU (`virtio`/`QEMU`). This bench catches **stutters, frame pacing drops, edge jitter, input-to-first-frame latency, exposed fill-color pixels, CPU-per-frame regressions, and panics**. It does **not** measure real shader/blur weight on Gabriel's physical GPU — validate GPU load separately on the real machine with read-only tools.

## 1. Run all scenes (`bench/run`)

```bash
bench/run <lume-bar-bin> <lume-comp-bin> [--launcher <bin>] [--out run.json] [--out-dir dir/] [--scenes dock,tiling]
```

Acquires the shared VM lock (`/tmp/lume-vm.lock`, compatible with `vm.sh`), configures the VM with Gabriel's dual screens (**1920x1200 @ scale 1.0** + **3840x2160 @ scale 1.5**), runs 9 scenes, and always restores the VM on exit:

- `dock` · `island` · `popover` · `launcher` (open + fast scroll) · `tiling` · `drag` · `resize_fast` · `resize_chromium` · `workspace_switch` · `leak` · `quadros-a-toa` (two screens: 30 fps video on `Virtual-2` + 40 keystrokes & 20 wheel notches on `Virtual-1`, counting empty frames per screen; `compare` limit is **0 extra empty frames** over baseline)

Each result records the local timestamp and VM CPU count/affinity (`vm_meta`) so runs across VM configuration changes are never mixed. Each fluidity scene emits a JSON object (and `<out-dir>/<scene>.json` with `--out-dir`) containing:
`frames`, `late_frames`, `worst_frame_ms`, `cpu_ms_per_frame` (per process + `total`), `jitter` (`mean_px`, `p95_px`, `max_px`, `reversals`), `input_to_first_frame_ms`, and `fill_color_pixels` (`max_frame_px`, `total_px`, `frames_with_fill`).

### Memory & GPU-texture leak gate (`bench/leak`)

```bash
bench/leak <lume-bar-bin> <lume-comp-bin> [--out leak.json]
```

Runs 100 tiling resizes with changing window content (checkpoints at 33/50/66/100), 30 minimize/restore cycles, 30 window open/close cycles, and 30 popover cycles, then waits 2.5 s idle with all test windows closed. Checks compositor-only VRAM (`drm-total-vram - drm-shared-vram <= 4 * screens_bytes + 40 MiB`) via `/proc/<pid>/fdinfo`, falling back to kernel `virtio_gpu_cmd_queue` live textures when the VM does not expose DRM VRAM counters (explicitly noted in the result), plus `VmRSS` for `lume-comp` and `lume-bar`. Exits `0` on pass, `1` on leak/growth.

### Single compositor release gate (`bench/portao`)

```bash
bench/portao <lume-bar-bin> <comp-base-bin> <comp-new-bin> [-n 2] [--out portao.json]
```

Runs `leak` on `<comp-new-bin>` plus alternating paired `compare` (`-n 2` by default, ~5 min VM target) across all fluidity scenes, prints a single-screen summary with VM time/CPUs and **total limits** (`<=base+threshold`), and exits `0` (`PORTAO: APROVADO` or `PORTAO: OLHAR` when a metric exceeded its floor inside wide noise) or `1` (`PORTAO: REPROVADO`).

### Shared VM guard (`bench/vm-guard.sh` & `bancada/vm.sh`)

Before and after every VM visit, `vm-guard.sh` checks `/tmp >= 800 MB` free (refusing in `pre` and listing top consumers without deleting other fronts' files), verifies `~/.local/bin/lume-comp` is ELF matching `lume-comp.antes`, restores `~/.local/bin/lume-bar` from `~/.local/share/lume-bancada/bench-backup/lume-bar.bak` (ELF only) if left as a `bench-wrapper` (e.g. after a reboot clears `/tmp/lume-bench-cache/*`), restores `motion.json`/`outputs.ron` from `~/.local/share/lume-bancada/ref/` if modified/empty, cleans leftover `/tmp/t-*/*.antes`, ensures the graphical session is alive, and names any script that left the VM dirty.

## 2. Compare two versions (`bench/compare`)

```bash
bench/compare <base> <new> [-n 3] [--scenes ...] [--out diff.json]
```

`<base>` and `<new>` can each be a directory containing `lume-bar` + `lume-comp` (e.g., `~/.local/share/lume-fluido/antes` and `novo`) or `bar_bin:comp_bin[:launcher_bin]`. Runs alternating counterbalanced pairs (`AB, BA, AB`) with at least 2 pairs, prints the total limit (`<=base+threshold`) for every metric, and returns one of five verdicts per scene:

- `better` (`melhor`) / `same` (`igual`, no regression larger than the floor or total limit) → passes (exit `0`).
- `review` (`olhar`) → candidate worsened past the metric floor inside wide noise (`floor < delta <= threshold`); inspect or re-run with more pairs (`-n 3`). Passes with warning (`PORTAO: OLHAR`, exit `0`).
- `worse` (`pior`) → fails (exit `1`). Minimum floors: latency **17 ms** (1 frame at 60 Hz), worst frame **5 ms**, late frames **2**, CPU/frame **15%**. Increase `-n` if VM noise widens a limit.
- `no_data` (`sem dados`) → missing scene/metric, fewer than 2 pairs, or mismatched `frame_stats_source` (`ipc` vs `capture`). Never passes (exit `1`).

## 3. Real-session "froze right now" recorder (`bench/freeze-recorder`)

Low-overhead (<1% of 1 core) in-memory ring buffer keeping the last 20 s of compositor frame stats, process-level CPU/wait, and GPU load **purely in RAM** (zero disk writes until triggered; keeps FDs and IPC socket open and backs off to 1 Hz when idle):

```bash
bench/freeze-recorder daemon                     # run in session background
bench/freeze-recorder dump "dragged chromium"    # bind this command to a shortcut -> prints saved JSON path
bench/freeze-recorder status                     # check daemon & buffer occupancy
bench/freeze-recorder stop                       # clean shutdown
```

> **Destructive counter warning (`frame_stats`):** `lume-comp`'s `frame_stats` IPC currently resets the compositor's counters on every read (`take_frame_stats`). Running `freeze-recorder` alongside `cpu.py`, `real.py`, `vigia.py`, or any other `frame_stats` reader corrupts their readings. `freeze-recorder` holds an exclusive lock (`$XDG_RUNTIME_DIR/lume-frame-stats.lock`) and refuses to start if another measurement tool is detected.

Dumps are saved atomically to `~/.local/state/lume-bench/freezes/freeze-YYYYMMDD-HHMMSS.json`. Sending `SIGUSR1` to the daemon also triggers a dump.

## 4. Multi-machine remote build (`bench/lume-remote`)

```bash
bench/lume-remote --list
bench/lume-remote [--dry-run] <colab|magalu|custom> <worktree> <cargo args...>
```

Each machine has its own queue lock (`/tmp/lume-remote-<host>.lock`) so `colab` and `magalu` never block each other. `dummy` and local machines are permanently blocked. Built-in `magalu` defaults to `ssh lume-build`, `/home/ubuntu/lume`, and `CARGO_BUILD_JOBS=8` (overridable via `~/.config/lume-remote/hosts.conf` or `LUME_MAGALU_{SSH,BASE,JOBS}`). Release binaries return to `<worktree>/.remote-out/`.
