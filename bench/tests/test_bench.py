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

from lib.stats import compare_runs  # noqa: E402
from vm_harness import parse_frame_log  # noqa: E402


def make_run(overrides: dict | None = None, panics: int = 0) -> dict:
    base_scene = {
        "frames": 100,
        "late_frames": 1,
        "worst_frame_ms": 18.0,
        "cpu_ms_per_frame": {"lume-comp": 1.2, "lume-bar": 0.8, "total": 2.0},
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
    def test_daemon_status_dump_stop(self):
        fr = str(BENCH_DIR / "freeze-recorder")
        with tempfile.TemporaryDirectory() as td:
            sock = os.path.join(td, "rec.sock")
            out_dir = os.path.join(td, "freezes")
            daemon = subprocess.Popen(
                [fr, "--sock", sock, "daemon", "--window", "2", "--interval-ms", "100", "--out-dir", out_dir],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            try:
                for _ in range(30):
                    if os.path.exists(sock):
                        break
                    time.sleep(0.05)
                time.sleep(0.35)
                st = subprocess.run([fr, "--sock", sock, "status"], capture_output=True, text=True, check=True)
                info = json.loads(st.stdout)
                self.assertTrue(info["ok"])
                self.assertGreaterEqual(info["samples"], 2)
                # Zero files written before dump is triggered.
                self.assertFalse(os.path.exists(out_dir))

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


if __name__ == "__main__":
    unittest.main()
