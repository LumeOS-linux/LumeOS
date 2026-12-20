#!/usr/bin/env python3
"""Unit tests for bench/ components (stats, log parser, lume-remote, freeze-recorder)."""

import fcntl
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

BENCH_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(BENCH_DIR))
sys.path.insert(0, str(BENCH_DIR / "vm"))

from lib.leak import compute_vram_budget_bytes, evaluate_leak  # noqa: E402
from lib.stats import compare_runs, format_compare_table  # noqa: E402
from vm_harness import VmHarness, parse_frame_log  # noqa: E402


def make_run(overrides: dict | None = None, panics: int = 0, source: str = "ipc") -> dict:
    base_scene = {
        "frame_stats_source": source,
        "frames": 100,
        "late_frames": 1,
        "worst_frame_ms": 18.0,
        "cpu_ms_per_frame": {"lume-comp": 5.0, "lume-bar": 2.0, "total": 7.0},
        "jitter": {"mean_px": 1.0, "p95_px": 2.0, "max_px": 4.0, "reversals": 1},
        "input_to_first_frame_ms": 20.0,
        "fill_color_pixels": {"max_frame_px": 0, "total_px": 0, "frames_with_fill": 0},
    }
    scenes = {}
    for name in ("dock", "island", "tiling", "resize_chromium"):
        sc = json.loads(json.dumps(base_scene))
        if overrides and name in overrides:
            for k, v in overrides[name].items():
                if isinstance(v, dict) and isinstance(sc.get(k), dict):
                    sc[k].update(v)
                else:
                    sc[k] = v
        scenes[name] = sc
    return {"panics": {"lume-comp": panics, "lume-bar": 0}, "scenes": scenes}


class StatsTests(unittest.TestCase):
    def test_identical_with_noise_is_same(self):
        a = [
            make_run({"dock": {"worst_frame_ms": 18.0, "late_frames": 1}}),
            make_run({"dock": {"worst_frame_ms": 21.0, "late_frames": 2}}),
            make_run({"dock": {"worst_frame_ms": 19.5, "late_frames": 1}}),
        ]
        b = [
            make_run({"dock": {"worst_frame_ms": 19.2, "late_frames": 2}}),
            make_run({"dock": {"worst_frame_ms": 20.1, "late_frames": 1}}),
            make_run({"dock": {"worst_frame_ms": 18.8, "late_frames": 2}}),
        ]
        rep = compare_runs(a, b)
        self.assertTrue(rep["passed"])
        self.assertEqual(rep["overall"], "same")
        for sc in rep["scenes"].values():
            self.assertEqual(sc["verdict"], "same")

    def test_planted_regression_fails(self):
        a = [make_run() for _ in range(3)]
        b = [
            make_run({"resize_chromium": {"fill_color_pixels": {"max_frame_px": 25000}}}),
            make_run({"resize_chromium": {"fill_color_pixels": {"max_frame_px": 28000}}}),
            make_run({"resize_chromium": {"fill_color_pixels": {"max_frame_px": 26500}}}),
        ]
        rep = compare_runs(a, b)
        self.assertFalse(rep["passed"])
        self.assertEqual(rep["overall"], "worse")
        self.assertEqual(rep["scenes"]["resize_chromium"]["verdict"], "worse")
        self.assertEqual(rep["scenes"]["dock"]["verdict"], "same")

    def test_improvement_passes_as_better(self):
        a = [make_run({"dock": {"worst_frame_ms": 40.0}}) for _ in range(3)]
        b = [make_run({"dock": {"worst_frame_ms": 16.0}}) for _ in range(3)]
        rep = compare_runs(a, b)
        self.assertTrue(rep["passed"])
        self.assertEqual(rep["overall"], "better")
        self.assertEqual(rep["scenes"]["dock"]["verdict"], "better")

    def test_panic_regression_fails(self):
        a = [make_run(panics=0) for _ in range(2)]
        b = [make_run(panics=1), make_run(panics=0)]
        rep = compare_runs(a, b)
        self.assertFalse(rep["passed"])
        self.assertTrue(rep["panics"]["regression"])

    def test_fewer_than_two_pairs_is_no_data_and_fails(self):
        rep = compare_runs([make_run()], [make_run()])
        self.assertFalse(rep["passed"])
        self.assertEqual(rep["overall"], "no_data")
        for sc in rep["scenes"].values():
            self.assertEqual(sc["verdict"], "no_data")

    def test_missing_scene_or_metric_in_new_is_no_data_and_fails(self):
        a = [make_run() for _ in range(2)]
        b = [make_run() for _ in range(2)]
        del b[0]["scenes"]["dock"]
        del b[1]["scenes"]["dock"]
        rep = compare_runs(a, b)
        self.assertFalse(rep["passed"])
        self.assertEqual(rep["overall"], "no_data")
        self.assertEqual(rep["scenes"]["dock"]["verdict"], "no_data")

        # Missing metric in new while base had it -> no_data and fails.
        b2 = [make_run({"island": {"input_to_first_frame_ms": None}}) for _ in range(2)]
        rep2 = compare_runs(a, b2)
        self.assertFalse(rep2["passed"])
        self.assertEqual(rep2["overall"], "no_data")
        self.assertEqual(rep2["scenes"]["island"]["verdict"], "no_data")

    def test_mismatched_frame_stats_source_is_no_data(self):
        a = [make_run(source="ipc") for _ in range(3)]
        b = [make_run(source="capture") for _ in range(3)]
        rep = compare_runs(a, b)
        self.assertFalse(rep["passed"])
        self.assertEqual(rep["overall"], "no_data")
        for sc in rep["scenes"].values():
            self.assertEqual(sc["verdict"], "no_data")
            by_k = {m["metric"]: m for m in sc["metrics"]}
            self.assertEqual(by_k["late_frames"]["verdict"], "no_data")
            self.assertEqual(by_k["worst_frame_ms"]["verdict"], "no_data")
            # Capture-based latency still evaluates normally.
            self.assertEqual(by_k["input_to_first_frame_ms"]["verdict"], "same")

    def test_tight_floors_catch_20ms_latency_and_20pct_cpu_and_show_limits(self):
        a = [make_run() for _ in range(3)]
        b = [
            make_run(
                {
                    "dock": {"input_to_first_frame_ms": 40.0},  # +20 ms (> 17 ms floor)
                    "tiling": {"cpu_ms_per_frame": {"lume-comp": 6.0, "lume-bar": 2.0, "total": 8.4}},  # +20% CPU
                }
            )
            for _ in range(3)
        ]
        rep = compare_runs(a, b)
        self.assertFalse(rep["passed"])
        self.assertEqual(rep["scenes"]["dock"]["verdict"], "worse")
        self.assertEqual(rep["scenes"]["tiling"]["verdict"], "worse")
        self.assertEqual(rep["scenes"]["island"]["verdict"], "same")
        table = format_compare_table(rep)
        self.assertIn("<=37.0ms", table)
        self.assertIn("<=23.0ms", table)
        self.assertIn("<=3.0f", table)


class FrameLogTests(unittest.TestCase):
    def test_parse_jitter_latency_fill(self):
        with tempfile.NamedTemporaryFile("w", delete=False) as tf:
            tf.write("# 3840x2160 step 2 fmt 1 output Virtual-1\n")
            tf.write("0 100.000 101.000 100,100,500,300,150000,255 - - - d0 v0\n")
            tf.write("1 116.667 117.667 110,100,500,300,150000,255 - - 100,100,510,300 d5000 v0\n")
            tf.write("2 133.333 134.333 120,100,500,300,150000,255 - - 110,100,510,300 d5000 v12000\n")
            tf.write("3 150.000 151.000 118,100,500,300,150000,255 - - 118,100,502,300 d5000 v0\n")
            path = tf.name
        try:
            info = parse_frame_log(path, [105.0], prefer_rgb=True)
            self.assertEqual(info["captured_frames"], 4)
            self.assertAlmostEqual(info["input_to_first_frame_ms"], 11.67, places=2)
            self.assertEqual(info["fill_color_pixels"]["max_frame_px"], 12000)
            self.assertEqual(info["fill_color_pixels"]["frames_with_fill"], 1)
            self.assertGreater(info["jitter"]["reversals"], 0)
        finally:
            os.unlink(path)


class LumeRemoteTests(unittest.TestCase):
    def test_dummy_blocked_and_independent_queues(self):
        lr = str(BENCH_DIR / "lume-remote")
        # 1. dummy must be rejected with exit code 2.
        p = subprocess.run([lr, "dummy", str(BENCH_DIR.parent), "check"], capture_output=True, text=True)
        self.assertEqual(p.returncode, 2)
        self.assertIn("dummy", p.stderr.lower())

        # 2. dry-run for colab and magalu must point to distinct lock files.
        with tempfile.TemporaryDirectory() as td:
            env = dict(
                os.environ,
                LUME_REMOTE_LOCK_DIR=td,
                LUME_REMOTE_HOSTS_CONF=os.path.join(td, "no-hosts.conf"),
            )
            c = subprocess.run([lr, "--dry-run", "colab", str(BENCH_DIR.parent), "check"], capture_output=True, text=True, env=env)
            m = subprocess.run([lr, "--dry-run", "magalu", str(BENCH_DIR.parent), "check"], capture_output=True, text=True, env=env)
            self.assertEqual(c.returncode, 0, c.stderr)
            self.assertEqual(m.returncode, 0, m.stderr)
            self.assertIn(f"lock={td}/lume-remote-colab.lock", c.stdout)
            self.assertIn(f"lock={td}/lume-remote-magalu.lock", m.stdout)
            self.assertIn("lume-build", m.stdout)
            self.assertIn("remote_dir=/home/ubuntu/lume/", m.stdout)
            self.assertIn("jobs=8", m.stdout)

            # 3. Holding colab lock must show colab=busy and magalu=idle in --list.
            fd = os.open(f"{td}/lume-remote-colab.lock", os.O_CREAT | os.O_RDWR, 0o600)
            try:
                fcntl.flock(fd, fcntl.LOCK_EX)
                lst = subprocess.run([lr, "--list"], capture_output=True, text=True, env=env)
                self.assertEqual(lst.returncode, 0)
                lines = {l.split()[0]: l.split()[1] for l in lst.stdout.splitlines()[1:] if l.strip()}
                self.assertEqual(lines.get("colab"), "busy")
                self.assertEqual(lines.get("magalu"), "idle")
            finally:
                fcntl.flock(fd, fcntl.LOCK_UN)
                os.close(fd)

    def test_shared_target_mtime_across_worktrees(self):
        """Regression test: A builds Y; B sends and builds only X; B sends again and MUST rebuild Y."""
        lr = str(BENCH_DIR / "lume-remote")
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            remote_base = td_p / "remote"
            fake_home = td_p / "home"
            bin_dir = fake_home / ".cargo" / "bin"
            bin_dir.mkdir(parents=True)

            # Fake cargo that behaves like real Cargo's mtime fingerprint on CARGO_TARGET_DIR.
            fake_cargo = bin_dir / "cargo"
            fake_cargo.write_text(
                "#!/usr/bin/env python3\n"
                "import os, sys, time\n"
                "from pathlib import Path\n"
                "pkg = sys.argv[sys.argv.index('-p') + 1]\n"
                "src = Path(f'{pkg}.rs')\n"
                "stamp = Path(os.environ['CARGO_TARGET_DIR']) / f'stamp-{pkg}'\n"
                "src_ns = src.stat().st_mtime_ns\n"
                "if not stamp.exists() or src_ns > stamp.stat().st_mtime_ns:\n"
                "    time.sleep(0.02)\n"
                "    stamp.write_text(src.read_text())\n"
                "    print(f'REBUILT {pkg}={src.read_text().strip()}')\n"
                "else:\n"
                "    print(f'CACHED {pkg}={stamp.read_text().strip()}')\n"
            )
            os.chmod(fake_cargo, 0o755)

            # Configure a local test host that runs the remote script via `bash -c`.
            hosts_conf = td_p / "hosts.conf"
            hosts_conf.write_text(f"testbox|bash -c|{remote_base}|4|0\n")

            # Create two git worktrees A and B with OLD source mtimes (2020-01-01) so tar carries old dates.
            old_ts = 1577836800  # 2020-01-01T00:00:00Z
            def make_wt(name: str, x_val: str, y_val: str) -> Path:
                wt = td_p / name
                wt.mkdir()
                subprocess.run(["git", "init", "-q"], cwd=wt, check=True)
                for fname, content in (("X.rs", x_val), ("Y.rs", y_val)):
                    fp = wt / fname
                    fp.write_text(content + "\n")
                    os.utime(fp, (old_ts, old_ts))
                return wt

            wt_a = make_wt("wt-a", "x_a", "y_a")
            wt_b = make_wt("wt-b", "x_b", "y_b")

            env = dict(
                os.environ,
                HOME=str(fake_home),
                LUME_REMOTE_LOCK_DIR=td,
                LUME_REMOTE_HOSTS_CONF=str(hosts_conf),
            )

            # 1. Front A builds Y -> builds y_a into shared target dir.
            r1 = subprocess.run([lr, "testbox", str(wt_a), "build", "-p", "Y"], capture_output=True, text=True, env=env)
            self.assertEqual(r1.returncode, 0, r1.stdout + r1.stderr)
            self.assertIn("REBUILT Y=y_a", r1.stdout)

            # 2. Front B sends its tree (with old tar mtimes!) and builds only X.
            time.sleep(0.05)
            r2 = subprocess.run([lr, "testbox", str(wt_b), "build", "-p", "X"], capture_output=True, text=True, env=env)
            self.assertEqual(r2.returncode, 0, r2.stdout + r2.stderr)
            self.assertIn("REBUILT X=x_b", r2.stdout)

            # 3. Front B sends again (tar again restores old 2020 mtime!) and builds Y.
            #    Must NOT reuse A's cached Y=y_a; must rebuild Y=y_b.
            time.sleep(0.05)
            r3 = subprocess.run([lr, "testbox", str(wt_b), "build", "-p", "Y"], capture_output=True, text=True, env=env)
            self.assertEqual(r3.returncode, 0, r3.stdout + r3.stderr)
            self.assertIn("REBUILT Y=y_b", r3.stdout)
            self.assertEqual((remote_base / "target-lumeos" / "stamp-Y").read_text().strip(), "y_b")

            # 4. Front B sends Y unchanged once more -> now stamp-Y is newer than Y.rs arrival time, so cached.
            time.sleep(0.05)
            r4 = subprocess.run([lr, "testbox", str(wt_b), "build", "-p", "Y"], capture_output=True, text=True, env=env)
            self.assertEqual(r4.returncode, 0, r4.stdout + r4.stderr)
            self.assertIn("CACHED Y=y_b", r4.stdout)


class FreezeRecorderTests(unittest.TestCase):
    def test_daemon_status_dump_stop_and_conflict_guard(self):
        fr = str(BENCH_DIR / "freeze-recorder")
        with tempfile.TemporaryDirectory() as td:
            sock = os.path.join(td, "rec.sock")
            lock = os.path.join(td, "stats.lock")
            out_dir = os.path.join(td, "freezes")
            daemon = subprocess.Popen(
                [
                    fr,
                    "--sock",
                    sock,
                    "--stats-lock",
                    lock,
                    "daemon",
                    "--window",
                    "2",
                    "--interval-ms",
                    "80",
                    "--idle-interval-ms",
                    "300",
                    "--out-dir",
                    out_dir,
                ],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                for _ in range(40):
                    if os.path.exists(sock):
                        break
                    time.sleep(0.05)
                time.sleep(0.45)
                st = subprocess.run([fr, "--sock", sock, "status"], capture_output=True, text=True, check=True)
                info = json.loads(st.stdout)
                self.assertTrue(info["ok"])
                self.assertGreaterEqual(info["samples"], 2)
                # Zero files written before dump is triggered.
                self.assertFalse(os.path.exists(out_dir))

                # A second daemon sharing the stats lock must refuse to start (exit 2).
                sock2 = os.path.join(td, "rec2.sock")
                dup = subprocess.run(
                    [fr, "--sock", sock2, "--stats-lock", lock, "daemon"],
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                self.assertEqual(dup.returncode, 2)
                self.assertIn("refusing to start", dup.stderr.lower())

                dp = subprocess.run([fr, "--sock", sock, "dump", "unit", "test"], capture_output=True, text=True, check=True)
                saved = Path(dp.stdout.strip())
                self.assertTrue(saved.is_file())
                data = json.loads(saved.read_text())
                self.assertEqual(data["note"], "unit test")
                self.assertGreaterEqual(data["sample_count"], 2)
            finally:
                subprocess.run([fr, "--sock", sock, "stop"], capture_output=True)
                daemon.wait(timeout=3)
                if daemon.stdout:
                    daemon.stdout.close()
                if daemon.stderr:
                    daemon.stderr.close()

    def test_refuses_to_start_when_conflicting_measurer_runs(self):
        fr = str(BENCH_DIR / "freeze-recorder")
        with tempfile.TemporaryDirectory() as td:
            sock = os.path.join(td, "rec.sock")
            lock = os.path.join(td, "stats.lock")
            fake_cpu_py = os.path.join(td, "cpu.py")
            Path(fake_cpu_py).write_text("# uses frame_stats\nimport time\ntime.sleep(5)\n")
            conflict = subprocess.Popen([sys.executable, fake_cpu_py])
            try:
                time.sleep(0.15)
                res = subprocess.run(
                    [fr, "--sock", sock, "--stats-lock", lock, "daemon"],
                    capture_output=True,
                    text=True,
                    timeout=5,
                )
                self.assertEqual(res.returncode, 2)
                self.assertIn("cpu.py", res.stderr)
            finally:
                conflict.terminate()
                conflict.wait(timeout=3)


class LeakGateTests(unittest.TestCase):
    def test_vram_budget_matches_plano_formula(self):
        # Gabriel's screens: 1920x1200 + 3840x2160 -> 4 * (9.216M + 33.1776M) + 40 MiB ~= 201.7 MiB
        outs = [
            {"name": "Virtual-2", "width": 1920, "height": 1200},
            {"name": "Virtual-1", "width": 3840, "height": 2160},
        ]
        budget = compute_vram_budget_bytes(outs)
        expected = 4 * (1920 * 1200 * 4 + 3840 * 2160 * 4) + 40 * 1024 * 1024
        self.assertEqual(budget, expected)

    def test_virtio_texture_leak_fails_comp_junto3_and_passes_comp_vaza1(self):
        outs = [{"name": "Virtual-1", "width": 3840, "height": 2160}]
        bad_raw = {
            "drm_vram_available": False,
            "virtio_textures_available": True,
            "before": {"comp_rss_mb": 120.0, "bar_rss_mb": 80.0, "live_textures_delta": 0},
            "at_50_resizes": {"comp_rss_mb": 125.0, "bar_rss_mb": 80.0, "live_textures_delta": 102},
            "at_100_resizes": {"comp_rss_mb": 130.0, "bar_rss_mb": 80.0, "live_textures_delta": 201},
            "blocks": [
                {"live_textures_delta": 67},
                {"live_textures_delta": 134},
                {"live_textures_delta": 201},
            ],
            "after_idle_2s": {"comp_rss_mb": 128.0, "bar_rss_mb": 81.0, "live_textures_delta": 201},
        }
        ev_bad = evaluate_leak(bad_raw, outs)
        self.assertFalse(ev_bad["passed"])
        self.assertEqual(ev_bad["verdict"], "fail")
        self.assertEqual(ev_bad["gpu_memory_method"], "virtio_gpu_live_textures")

        good_raw = {
            "drm_vram_available": False,
            "virtio_textures_available": True,
            "before": {"comp_rss_mb": 120.0, "bar_rss_mb": 80.0, "live_textures_delta": 0},
            "at_50_resizes": {"comp_rss_mb": 123.0, "bar_rss_mb": 81.0, "live_textures_delta": 14},
            "at_100_resizes": {"comp_rss_mb": 124.0, "bar_rss_mb": 81.0, "live_textures_delta": 14},
            "blocks": [
                {"live_textures_delta": 14},
                {"live_textures_delta": 15},
                {"live_textures_delta": 14},
            ],
            "after_idle_2s": {"comp_rss_mb": 123.0, "bar_rss_mb": 81.0, "live_textures_delta": 12},
        }
        ev_good = evaluate_leak(good_raw, outs)
        self.assertTrue(ev_good["passed"], ev_good["reasons"])
        self.assertEqual(ev_good["verdict"], "pass")

    def test_drm_vram_budget_exceeded_fails(self):
        outs = [{"name": "Virtual-1", "width": 1280, "height": 800}]  # budget ~ 55.6 MiB
        mib = 1024 * 1024
        over_raw = {
            "drm_vram_available": True,
            "virtio_textures_available": False,
            "before": {"comp_rss_mb": 100.0, "bar_rss_mb": 60.0, "comp_only_vram_bytes": 40 * mib},
            "at_50_resizes": {"comp_rss_mb": 102.0, "bar_rss_mb": 60.0, "comp_only_vram_bytes": 60 * mib},
            "at_100_resizes": {"comp_rss_mb": 104.0, "bar_rss_mb": 60.0, "comp_only_vram_bytes": 90 * mib},
            "blocks": [
                {"comp_only_vram_bytes": 50 * mib},
                {"comp_only_vram_bytes": 70 * mib},
                {"comp_only_vram_bytes": 90 * mib},
            ],
            "after_idle_2s": {"comp_rss_mb": 102.0, "bar_rss_mb": 60.0, "comp_only_vram_bytes": 80 * mib},
        }
        ev = evaluate_leak(over_raw, outs)
        self.assertFalse(ev["passed"])
        self.assertEqual(ev["gpu_memory_method"], "drm_fdinfo_vram")


class VmGuardTests(unittest.TestCase):
    def test_guard_restores_dirty_state_and_refuses_low_tmp_space(self):
        guard = str(BENCH_DIR / "vm-guard.sh")
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            h = td_p / "home"
            tmp_dir = td_p / "tmp"
            (h / ".local/bin").mkdir(parents=True)
            (h / ".config/lumeos").mkdir(parents=True)
            (h / ".local/state/cosmic-comp").mkdir(parents=True)
            tmp_dir.mkdir()

            elf_bytes = b"\x7fELF" + b"\x00" * 60
            comp = h / ".local/bin/lume-comp"
            comp_orig = h / ".local/bin/lume-comp.antes"
            comp.write_bytes(elf_bytes)
            comp_orig.write_bytes(elf_bytes)
            os.chmod(comp, 0o755)
            os.chmod(comp_orig, 0o755)

            motion = h / ".config/lumeos/motion.json"
            outputs = h / ".local/state/cosmic-comp/outputs.ron"
            m0 = '{"enabled":true,"global_speed":1.0}\n'
            o0 = '(\n  mode: ((3840, 2160), Some(60000)),\n  scale: 1.5,\n)\n'
            motion.write_text(m0)
            outputs.write_text(o0)

            env = dict(
                os.environ,
                HOME=str(h),
                LUME_VM_GUARD_LOCAL="1",
                LUME_GUARD_TMP_DIR=str(tmp_dir),
                LUME_GUARD_SKIP_SESSION="1",
                LUME_VM_MIN_TMP_MB="1",
            )

            # 1. Clean pre check seeds references and passes quietly.
            r1 = subprocess.run([guard, "pre", "clean-script.sh"], capture_output=True, text=True, env=env)
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertTrue((h / ".local/share/lume-bancada/ref/motion.json").is_file())

            # 2. Simulate dirty script: wrapper in lume-comp, 0-byte motion.json, leftover /tmp/t-tiling/motion.antes.
            comp.write_text("#!/bin/sh\nexec /tmp/bad\n")
            motion.write_text("")
            (tmp_dir / "t-tiling").mkdir()
            leftover = tmp_dir / "t-tiling/motion.antes"
            leftover.write_text("{}")

            r2 = subprocess.run([guard, "post", "dirty-script.sh"], capture_output=True, text=True, env=env)
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertIn("dirty-script.sh", r2.stderr)
            self.assertEqual(comp.read_bytes(), elf_bytes)
            self.assertEqual(motion.read_text(), m0)
            self.assertFalse(leftover.exists())

            # 3. Simulate low /tmp free space (require absurdly huge MB) -> pre must refuse with exit 8.
            env_low = dict(env, LUME_VM_MIN_TMP_MB="999999999")
            r3 = subprocess.run([guard, "pre", "blocked.sh"], capture_output=True, text=True, env=env_low)
            self.assertEqual(r3.returncode, 8)
            self.assertIn("REFUSING", r3.stderr)

    def test_guard_restores_lume_bar_bench_wrapper_only_from_elf_backup(self):
        guard = str(BENCH_DIR / "vm-guard.sh")
        with tempfile.TemporaryDirectory() as td:
            td_p = Path(td)
            h = td_p / "home"
            tmp_dir = td_p / "tmp"
            (h / ".local/bin").mkdir(parents=True)
            (h / ".config/lumeos").mkdir(parents=True)
            (h / ".local/state/cosmic-comp").mkdir(parents=True)
            (h / ".local/share/lume-bancada/bench-backup").mkdir(parents=True)
            tmp_dir.mkdir()

            comp_elf = b"\x7fELF" + b"\x01" * 60
            bar_elf_old = b"\x7fELF" + b"\x02" * 60
            bar_elf_new = b"\x7fELF" + b"\x03" * 60
            (h / ".local/bin/lume-comp").write_bytes(comp_elf)
            (h / ".local/bin/lume-comp.antes").write_bytes(comp_elf)
            bar_bin = h / ".local/bin/lume-bar"
            bar_bak = h / ".local/share/lume-bancada/bench-backup/lume-bar.bak"
            bar_bin.write_bytes(bar_elf_new)
            bar_bak.write_bytes(bar_elf_old)
            (h / ".config/lumeos/motion.json").write_text('{"enabled":true,"global_speed":1.0}\n')
            (h / ".local/state/cosmic-comp/outputs.ron").write_text('(mode: ((3840, 2160), Some(60000)),)\n')

            env = dict(
                os.environ,
                HOME=str(h),
                LUME_VM_GUARD_LOCAL="1",
                LUME_GUARD_TMP_DIR=str(tmp_dir),
                LUME_GUARD_SKIP_SESSION="1",
                LUME_VM_MIN_TMP_MB="1",
            )

            # 1. Real ELF lume-bar (even if newer than lume-bar.bak) MUST NOT be overwritten.
            r1 = subprocess.run([guard, "pre", "real-bar.sh"], capture_output=True, text=True, env=env)
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertEqual(bar_bin.read_bytes(), bar_elf_new)

            # 2. Broken bench-wrapper pointing to vanished /tmp/lume-bench-cache/... MUST be restored from ELF backup.
            bar_bin.write_text("#!/usr/bin/env bash\n# bench-wrapper\nexec /tmp/lume-bench-cache/gone \"$@\"\n")
            r2 = subprocess.run([guard, "pre", "after-reboot.sh"], capture_output=True, text=True, env=env)
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertIn("lume-bar restored from bench-backup", r2.stderr)
            self.assertEqual(bar_bin.read_bytes(), bar_elf_old)

            # 3. Broken bench-wrapper when backup is NOT ELF MUST fail (exit 8) and NOT copy garbage.
            bar_bin.write_text("#!/usr/bin/env bash\n# bench-wrapper\nexec /tmp/lume-bench-cache/gone \"$@\"\n")
            bar_bak.write_text("not-an-elf-file")
            r3 = subprocess.run([guard, "pre", "bad-bak.sh"], capture_output=True, text=True, env=env)
            self.assertEqual(r3.returncode, 8)
            self.assertIn("missing or not ELF", r3.stderr)
            self.assertIn("bench-wrapper", bar_bin.read_text())


class PortaoVerdictTests(unittest.TestCase):
    def test_review_olhar_verdict_and_total_limit(self):
        import importlib.machinery
        import importlib.util

        # Construct n=2 runs where cpu/f jumps +8.5 ms (past 15% floor = 1.9 ms),
        # while noise at n=2 (t=12.71) inflates threshold above 8.5 -> verdict must be `review` ("olhar"),
        # and total_limit must equal base_median + threshold.
        def mk_run(cpu_tot: float, lat: float = 50.0):
            return {
                "panics": {"lume-comp": 0, "lume-bar": 0},
                "scenes": {
                    "launcher": {
                        "frame_stats_source": "ipc",
                        "late_frames": 1,
                        "worst_frame_ms": 20.0,
                        "cpu_ms_per_frame": {"lume-comp": cpu_tot * 0.6, "lume-bar": cpu_tot * 0.4, "total": cpu_tot},
                        "jitter": {"p95_px": 2.0, "reversals": 0},
                        "input_to_first_frame_ms": lat,
                        "fill_color_pixels": {"max_frame_px": 10},
                    }
                },
            }

        base_runs = [mk_run(11.7), mk_run(13.7)]  # med = 12.7
        new_runs = [mk_run(20.0), mk_run(22.4)]   # med = 21.2, diffs = [+8.3, +8.7], med_d = +8.5
        rep = compare_runs(base_runs, new_runs)
        self.assertTrue(rep["passed"])
        self.assertEqual(rep["overall"], "review")
        self.assertEqual(rep["scenes"]["launcher"]["verdict"], "review")
        cpu_m = next(m for m in rep["scenes"]["launcher"]["metrics"] if m["label"] == "cpu/f")
        self.assertEqual(cpu_m["verdict"], "review")
        self.assertAlmostEqual(cpu_m["total_limit"], cpu_m["base_median"] + cpu_m["threshold"], places=3)
        self.assertGreater(cpu_m["total_limit"], cpu_m["new_median"])

        # Load bench/portao module and verify one-screen formatter displays total limit and PORTAO: OLHAR.
        loader = importlib.machinery.SourceFileLoader("bench_portao_mod", str(BENCH_DIR / "portao"))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        assert spec is not None
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)

        leak_data = {"local_time": "2026-12-20T00:25:00-03:00", "vm_meta": {"vm_cpus": 8, "host_cpu_affinity": "yyyy"}}
        leak_ev = {
            "passed": True,
            "reasons": [],
            "vram_budget_mb": 100.0,
            "summary": {
                "comp_vram_before_mb": None,
                "comp_vram_after_mb": None,
                "live_textures_at_50": 0,
                "live_textures_at_100": 1,
                "live_textures_after_idle_2s": 0,
                "comp_rss_delta_mb": 1.0,
                "bar_rss_delta_mb": 0.5,
            },
        }
        txt = mod.format_one_screen(
            Path("lume-bar"), Path("comp-base"), Path("comp-new"), leak_data, leak_ev, rep, 300.0, 290.0
        )
        self.assertIn("KEY METRICS (base/new <=total)", txt)
        self.assertIn("review (olhar)", txt)
        self.assertIn(f"<={cpu_m['total_limit']:.1f}", txt)
        self.assertIn("PORTAO: OLHAR (exit 0)", txt)


class QuadrosAToaTests(unittest.TestCase):
    def _run_with_empty(self, v1: int | None, v2: int | None, source: str = "ipc") -> dict:
        tot = (v1 + v2) if (v1 is not None and v2 is not None) else None
        return {
            "panics": {"lume-comp": 0, "lume-bar": 0},
            "scenes": {
                "quadros-a-toa": {
                    "frame_stats_source": source,
                    "empty_frames": {
                        "per_output": {"Virtual-1": v1, "Virtual-2": v2},
                        "total": tot,
                    },
                }
            },
        }

    def test_zero_extra_empty_frames_limit(self):
        # 0 vs 0 -> same (passes)
        rep_same = compare_runs(
            [self._run_with_empty(0, 0), self._run_with_empty(0, 0)],
            [self._run_with_empty(0, 0), self._run_with_empty(0, 0)],
        )
        self.assertTrue(rep_same["passed"])
        self.assertEqual(rep_same["scenes"]["quadros-a-toa"]["verdict"], "same")

        # +1 extra empty frame on Virtual-1 -> worse (fails immediately; limit = 0)
        rep_worse = compare_runs(
            [self._run_with_empty(0, 0), self._run_with_empty(0, 0)],
            [self._run_with_empty(1, 0), self._run_with_empty(1, 0)],
        )
        self.assertFalse(rep_worse["passed"])
        self.assertEqual(rep_worse["scenes"]["quadros-a-toa"]["verdict"], "worse")

        # 20 -> 0 empty frames -> better (passes)
        rep_better = compare_runs(
            [self._run_with_empty(20, 10), self._run_with_empty(22, 8)],
            [self._run_with_empty(0, 0), self._run_with_empty(0, 0)],
        )
        self.assertTrue(rep_better["passed"])
        self.assertEqual(rep_better["scenes"]["quadros-a-toa"]["verdict"], "better")

        # Missing empty counter -> no_data (fails)
        rep_nodata = compare_runs(
            [self._run_with_empty(0, 0), self._run_with_empty(0, 0)],
            [self._run_with_empty(None, None), self._run_with_empty(None, None)],
        )
        self.assertFalse(rep_nodata["passed"])
        self.assertEqual(rep_nodata["scenes"]["quadros-a-toa"]["verdict"], "no_data")

    def _run_scene_with_fakes(
        self,
        *,
        keys_pressed: int = 40,
        wheel_steps: int = 20,
        ff_die_on_phase: str | None = None,
        app_die_on_phase: str | None = None,
        app_hang_on_quit: bool = False,
        typing_v1_frames: int = 40,
        typing_v2_frames: int = 78,
        wheel_v1_frames: int = 0,
        wheel_v2_frames: int = 23,
        app_window_appears: bool = True,
        ff_output: str = "Virtual-2",
    ):
        import argparse
        from unittest import mock

        class FakeProc:
            def __init__(self, name: str, on_quit_write=None):
                self.name = name
                self.returncode: int | None = None
                self.terminated = False
                self.killed = False
                self.waited = False
                self._on_quit_write = on_quit_write

            def poll(self):
                return self.returncode

            def terminate(self):
                self.terminated = True
                if self.returncode is None:
                    self.returncode = -15

            def kill(self):
                self.killed = True
                if self.returncode is None:
                    self.returncode = -9

            def wait(self, timeout=None):
                self.waited = True
                if self.returncode is None:
                    if self.name == "type_app" and app_hang_on_quit:
                        raise subprocess.TimeoutExpired(cmd="type_app", timeout=timeout or 1.0)
                    if self._on_quit_write:
                        self._on_quit_write()
                    self.returncode = 0
                return self.returncode

        with tempfile.TemporaryDirectory() as td:
            args = argparse.Namespace(
                work_dir=td,
                bar="/bin/true",
                comp="/bin/true",
                launcher="",
                scenes="quadros-a-toa",
            )
            harness = VmHarness(args)
            harness.env = {
                "XDG_RUNTIME_DIR": td,
                "WAYLAND_DISPLAY": "wayland-test",
                "LUME_COMP_SOCK": str(Path(td) / "comp.sock"),
            }
            harness.out_4k = {
                "name": "Virtual-1",
                "x": 1920,
                "y": 0,
                "width": 3840,
                "height": 2160,
                "scale": 1.5,
                "lw": 2560.0,
                "lh": 1440.0,
            }
            harness.out_1080 = {
                "name": "Virtual-2",
                "x": 0,
                "y": 0,
                "width": 1920,
                "height": 1200,
                "scale": 1.0,
                "lw": 1920.0,
                "lh": 1200.0,
            }

            clock = [100.0]
            procs: dict[str, FakeProc] = {}
            kill_calls = [0]

            def fake_monotonic():
                return clock[0]

            def write_type_app_json(out_file: str):
                payload = {
                    "keys_pressed": keys_pressed,
                    "keys_released": keys_pressed,
                    "key_ev_recv_ms": {"n": keys_pressed, "med": 1.0, "p95": 2.0, "max": 3.0} if keys_pressed else {"n": 0},
                    "key_ev_pres_ms": {"n": keys_pressed, "med": 14.5, "p95": 17.0, "max": 19.0} if keys_pressed else {"n": 0},
                    "wheel_ev_recv_ms": {"n": wheel_steps, "med": 0.5, "p95": 1.0, "max": 1.5} if wheel_steps else {"n": 0},
                }
                Path(out_file).write_text(json.dumps(payload) + "\n")

            def fake_popen(cmd, **kwargs):
                if cmd and cmd[0] == "ffplay":
                    p = FakeProc("ffplay")
                    procs["ffplay"] = p
                    return p
                ready_file = cmd[3]
                out_file = cmd[4]
                Path(ready_file).write_text("12345")
                p = FakeProc("type_app", on_quit_write=lambda: write_type_app_json(out_file))
                procs["type_app"] = p
                return p

            class FakeMouse:
                def send(self, payload):
                    op = payload.get("op")
                    if op == "type_keys" and payload.get("codes") != [16]:
                        clock[0] += 2.58
                        if ff_die_on_phase == "typing" and "ffplay" in procs:
                            procs["ffplay"].returncode = -9
                        if app_die_on_phase == "typing" and "type_app" in procs:
                            procs["type_app"].returncode = -9
                    elif op == "scroll":
                        clock[0] += 0.78
                        if ff_die_on_phase == "wheel" and "ffplay" in procs:
                            procs["ffplay"].returncode = 1
                        if app_die_on_phase == "wheel" and "type_app" in procs:
                            procs["type_app"].returncode = -9
                    elif op == "type_keys" and payload.get("codes") == [16]:
                        if "type_app" in procs and procs["type_app"].returncode is None and not app_hang_on_quit:
                            procs["type_app"].wait()
                    return {"ok": True, "t_first_ms": clock[0] * 1000.0}

            harness.mouse = FakeMouse()
            harness.snapshot = lambda: {
                "outputs": [
                    {"name": "Virtual-1", "active_workspace": 1},
                    {"name": "Virtual-2", "active_workspace": 2},
                ],
                "windows": [],
                "focused_output": "Virtual-1",
            }
            harness.ipc = lambda obj, timeout=3.0: {"ok": True}

            def fake_wait_window(substr, timeout=5.0):
                if substr in ("ffplay", "testsrc"):
                    return {"id": 10, "output": ff_output, "x": 2000 if ff_output == "Virtual-1" else 0, "y": 100, "width": 853, "height": 512, "floating": True}
                if substr == "bench.type-app":
                    if not app_window_appears:
                        return None
                    return {"id": 20, "output": "Virtual-1", "x": 2000, "y": 100, "width": 800, "height": 600}
                return None

            harness.wait_window = fake_wait_window
            harness.ensure_focus_virtual1 = lambda: None

            def fake_kill_test_apps():
                kill_calls[0] += 1

            harness.kill_test_apps = fake_kill_test_apps

            fs_calls = [0]

            def fake_frame_stats():
                fs_calls[0] += 1
                if fs_calls[0] == 1:
                    return {"ok": True, "outputs": {}}
                if fs_calls[0] == 2:
                    return {
                        "ok": True,
                        "outputs": {
                            "Virtual-1": {"frames": typing_v1_frames, "late": 0, "longest_ms": 15.0, "empty": 0},
                            "Virtual-2": {"frames": typing_v2_frames, "late": 0, "longest_ms": 16.0, "empty": 0},
                        },
                    }
                return {
                    "ok": True,
                    "outputs": {
                        "Virtual-1": {"frames": wheel_v1_frames, "late": 0, "longest_ms": 0.0, "empty": 0},
                        "Virtual-2": {"frames": wheel_v2_frames, "late": 0, "longest_ms": 16.0, "empty": 0},
                    },
                }

            harness.frame_stats = fake_frame_stats

            with (
                mock.patch("vm_harness.subprocess.Popen", side_effect=fake_popen),
                mock.patch("vm_harness.time.sleep", return_value=None),
                mock.patch("vm_harness.time.monotonic", side_effect=fake_monotonic),
                mock.patch("vm_harness.snapshot_cpu_ms", return_value={"lume-comp": 0.0, "lume-bar": 0.0}),
            ):
                try:
                    res = harness.scene_quadros_a_toa()
                    return res, None, procs, kill_calls[0]
                except Exception as exc:
                    return None, exc, procs, kill_calls[0]

    def test_scene_quadros_a_toa_happy_path(self):
        res, err, procs, _ = self._run_scene_with_fakes()
        self.assertIsNone(err)
        self.assertIsNotNone(res)
        self.assertEqual(res["empty_frames"]["total"], 0)
        self.assertEqual(res["type_app"]["keys_pressed"], 40)
        self.assertEqual(res["type_app"]["wheel_ev_recv_ms"]["n"], 20)
        self.assertIsNotNone(procs["ffplay"].poll())
        self.assertIsNotNone(procs["type_app"].poll())

    def test_scene_quadros_a_toa_rejects_fewer_than_40_keys(self):
        res, err, procs, _ = self._run_scene_with_fakes(keys_pressed=12)
        self.assertIsNone(res)
        self.assertIsInstance(err, RuntimeError)
        self.assertIn("keys_pressed=12", str(err))
        self.assertIsNotNone(procs["ffplay"].poll())
        self.assertIsNotNone(procs["type_app"].poll())

    def test_scene_quadros_a_toa_rejects_fewer_than_20_wheel_steps(self):
        res, err, procs, _ = self._run_scene_with_fakes(wheel_steps=5)
        self.assertIsNone(res)
        self.assertIsInstance(err, RuntimeError)
        self.assertIn("wheel_steps=5", str(err))
        self.assertIsNotNone(procs["ffplay"].poll())
        self.assertIsNotNone(procs["type_app"].poll())

    def test_scene_quadros_a_toa_rejects_ffplay_dead_mid_run(self):
        res, err, procs, _ = self._run_scene_with_fakes(ff_die_on_phase="typing")
        self.assertIsNone(res)
        self.assertIsInstance(err, RuntimeError)
        self.assertIn("ffplay", str(err))
        self.assertIsNotNone(procs["type_app"].poll())

        res2, err2, procs2, _ = self._run_scene_with_fakes(ff_die_on_phase="wheel")
        self.assertIsNone(res2)
        self.assertIsInstance(err2, RuntimeError)
        self.assertIn("ffplay", str(err2))
        self.assertIsNotNone(procs2["type_app"].poll())

    def test_scene_quadros_a_toa_rejects_type_app_dead_mid_run(self):
        res, err, procs, _ = self._run_scene_with_fakes(app_die_on_phase="typing")
        self.assertIsNone(res)
        self.assertIsInstance(err, RuntimeError)
        self.assertIn("bench.type-app", str(err))
        self.assertIsNotNone(procs["ffplay"].poll())

    def test_scene_quadros_a_toa_rejects_insufficient_frames_on_either_screen(self):
        # Virtual-2 drew almost nothing despite 3.36 s duration (30 fps video expected ~100 frames)
        res_v2, err_v2, _, _ = self._run_scene_with_fakes(typing_v2_frames=2, wheel_v2_frames=0)
        self.assertIsNone(res_v2)
        self.assertIsInstance(err_v2, RuntimeError)
        self.assertIn("Virtual-2", str(err_v2))

        # Virtual-1 drew nothing (type_app did not render on Virtual-1)
        res_v1, err_v1, _, _ = self._run_scene_with_fakes(typing_v1_frames=0, wheel_v1_frames=0)
        self.assertIsNone(res_v1)
        self.assertIsInstance(err_v1, RuntimeError)
        self.assertIn("Virtual-1", str(err_v1))

    def test_scene_quadros_a_toa_cleans_up_procs_when_setup_raises(self):
        # Failure after ffplay spawned (ffplay stayed on Virtual-1 instead of Virtual-2):
        # ffplay must be terminated, never left alive.
        res1, err1, procs1, kills1 = self._run_scene_with_fakes(ff_output="Virtual-1")
        self.assertIsNone(res1)
        self.assertIsInstance(err1, RuntimeError)
        self.assertIsNotNone(procs1["ffplay"].poll())
        self.assertGreaterEqual(kills1, 2)  # initial cleanup + finally cleanup

        # Failure when bench.type-app window never appears: both procs must be stopped and kill_test_apps run.
        res2, err2, procs2, kills2 = self._run_scene_with_fakes(app_window_appears=False)
        self.assertIsNone(res2)
        self.assertIsInstance(err2, RuntimeError)
        self.assertIsNotNone(procs2["ffplay"].poll())
        self.assertIsNotNone(procs2["type_app"].poll())
        self.assertGreaterEqual(kills2, 2)


if __name__ == "__main__":
    unittest.main()
