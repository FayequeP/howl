"""Known workloads measured through the real command line. Windows only."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

from report import summarize

HERE = Path(__file__).resolve().parent
TOOL = HERE / "windows_profile.py"
MIB = 1024 ** 2

BURN = "import time\nwhile time.process_time() < {seconds}: pass\n"
HOLD = "import time\nblock = bytearray(b'x') * ({mib} * 1024 ** 2)\ntime.sleep({seconds})\n"
SPAWN = "import subprocess, sys\nsubprocess.run([{exe!r}, '-c', {code!r}], check=True)\n"

# Ties its child to a second job, as Howl does with llama-server.
NESTED = """
import ctypes, subprocess, sys
from ctypes import wintypes as W
sys.path.insert(0, {probe!r})
from job_probe import Limits, assign, check, create_job, set_job
job = check(create_job(None, None))
limit = Limits()
limit.flags = 0x2000
check(set_job(job, 9, ctypes.byref(limit), ctypes.sizeof(limit)))
child = subprocess.Popen([{exe!r}, '-c', {code!r}])
check(assign(job, int(child._handle)))
sys.exit(child.wait())
"""


def spawn(code, exe=sys.executable):
    return SPAWN.format(exe=str(exe), code=code)


@unittest.skipUnless(sys.platform == "win32", "measures Windows processes")
class KnownWorkloads(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.out = self.folder / "session.json"

    def profile(self, *options, command, env=None):
        return subprocess.run(
            [sys.executable, "-B", TOOL, "run", "--label", "test", "--out", self.out, *options, "--", *command],
            capture_output=True, text=True, timeout=60, env=env,
        )

    def measure(self, code, *options, **keywords):
        self.ran = self.profile(*options, command=[sys.executable, "-c", code], **keywords)
        self.assertTrue(self.out.exists(), self.ran.stderr)
        return json.loads(self.out.read_text())

    def named_python(self, name):
        """Python under another program's name, to stand in for that program."""
        home = Path(sys.executable).parent
        folder = self.folder / "named"
        folder.mkdir(exist_ok=True)
        for file in [*home.glob("*.dll"), *home.glob("python*.zip"), *home.glob("python*._pth"), *home.glob("*.pyd")]:
            shutil.copy(file, folder)
        shutil.copy(sys.executable, folder / name)
        return folder / name, os.environ | {"PYTHONHOME": sys.base_prefix}

    def test_memory_of_a_child_and_its_parent_is_added_up(self):
        code = "import subprocess, sys\n" \
            f"child = subprocess.Popen([sys.executable, '-c', {HOLD.format(mib=200, seconds=2)!r}])\n" \
            + HOLD.format(mib=100, seconds=1) + "child.wait()\n"
        session = self.measure(code)
        for field in ("working_set", "commit"):
            peak = max(s["roles"]["other"][field] for s in session["samples"] if "other" in s["roles"])
            self.assertGreater(peak, 300 * MIB, field)
            self.assertLess(peak, 400 * MIB, field)
        self.assertGreater(session["job"]["peak_commit"], 300 * MIB)

    def test_a_mapped_file_is_in_the_working_set_and_not_in_commit(self):
        weights = self.folder / "weights"
        weights.write_bytes(bytes(200 * MIB))
        session = self.measure(
            f"import mmap, time\nfile = open({str(weights)!r}, 'rb')\n"
            "view = mmap.mmap(file.fileno(), 0, access=mmap.ACCESS_READ)\n"
            "sum(view[at] for at in range(0, len(view), 4096))\ntime.sleep(1)\n"
        )
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        seen = [s["roles"]["other"] for s in session["samples"] if "other" in s["roles"]]
        self.assertGreater(max(role["working_set"] for role in seen), 200 * MIB)
        self.assertLess(max(role["commit"] for role in seen), 100 * MIB)
        if seen[0]["private_working_set"] is not None:
            self.assertLess(max(role["private_working_set"] for role in seen), 100 * MIB)

    def test_a_trial_may_end_exactly_with_its_session(self):
        session = self.measure(HOLD.format(mib=1, seconds=0.2))
        times = [session["started_unix_ms"], *(s["at_ms"] for s in session["samples"])]
        self.assertTrue(all(type(at) is int for at in times), "fractions do not survive adding a Unix time")
        self.assertEqual(session["samples"][0]["at_ms"], 0)

    def test_a_programs_own_clock_agrees_with_the_session(self):
        said = self.folder / "said"
        session = self.measure(
            f"import pathlib, time\ntime.sleep(1)\npathlib.Path({str(said)!r}).write_text(str(time.time() * 1000))\n"
        )
        self.assertLess(session["clock_drift_ms"], session["interval_ms"])
        at = float(said.read_text()) - session["started_unix_ms"]
        self.assertGreater(at, 1000 - 20)
        self.assertLess(at, session["samples"][-1]["at_ms"] + 20)

    def test_cpu_time_is_the_time_the_work_used(self):
        session = self.measure(spawn(BURN.format(seconds=2)))
        self.assertGreater(session["job"]["cpu_ms"], 1900)
        self.assertLess(session["job"]["cpu_ms"], 3500)
        self.assertLess(session["job"]["unattributed_cpu_ms"], 500)

    def test_a_child_no_sample_saw_still_counts(self):
        session = self.measure(spawn(BURN.format(seconds=0.5)), "--interval-ms", "5000")
        self.assertGreaterEqual(session["job"]["processes"], 2)
        self.assertGreater(session["job"]["cpu_ms"], 450)
        self.assertGreater(session["job"]["unattributed_cpu_ms"], 400)

    def test_processes_that_end_while_they_are_read_do_not_end_the_run(self):
        code = "import subprocess\nfor _ in range(150): subprocess.run(['cmd', '/c', 'exit'])\n"
        session = self.measure(code, "--interval-ms", "1")
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        self.assertGreaterEqual(session["job"]["processes"], 151)
        self.assertEqual(session["unreadable_processes"], 0)

    def test_the_model_server_is_measured_inside_howls_own_job(self):
        server, env = self.named_python("llama-server.exe")
        session = self.measure(NESTED.format(
            probe=str(HERE.parents[1] / "benchmarks" / "low-spec"), exe=str(server),
            code=HOLD.format(mib=150, seconds=1.5) + BURN.format(seconds=1),
        ), env=env)
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        model = [s["roles"]["model"] for s in session["samples"] if "model" in s["roles"]]
        self.assertGreater(max(m["working_set"] for m in model), 150 * MIB)
        self.assertGreater(model[-1]["cpu_ms"], 900)

    def test_a_model_server_that_stops_and_starts_again_is_one_family_and_not_a_second_cold_run(self):
        server, env = self.named_python("llama-server.exe")
        howl, _ = self.named_python("howl-tray.exe")
        model = spawn(HOLD.format(mib=150, seconds=0.5) + BURN.format(seconds=1), exe=server)
        self.ran = self.profile(command=[howl, "-c", f"{model}import time\ntime.sleep(1.5)\n{model}"], env=env)
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        session = json.loads(self.out.read_text())
        model = [(s["at_ms"], s["roles"]["model"]) for s in session["samples"] if "model" in s["roles"]]
        used = [role["cpu_ms"] for _, role in model]
        self.assertEqual(used, sorted(used), "CPU of the first server is kept when it exits")
        stopped = next(at for at, role in model if not role["processes"])
        restarted = next(at for at, role in model if at > stopped and role["processes"])
        self.assertGreater(restarted - stopped, 1000)

        def trial(state, start, end):
            started = session["started_unix_ms"]
            return {
                "label": "test", "case": "T01", "state": state, "verified": True,
                "started_unix_ms": started + start, "ended_unix_ms": started + end,
            }
        first = trial("cold", 0, stopped)
        gap = trial("idle", stopped, stopped + 1000)
        second = stopped + 1000, session["samples"][-1]["at_ms"]
        summary = summarize([session], [first, gap, trial("after_idle", *second)])
        self.assertEqual(summary["problems"], [])
        for state in ("cold", "after_idle"):
            measured = summary["groups"]["test", state]
            self.assertGreater(measured["cpu_ms_per_verified"], 900, state)
            self.assertLess(measured["cpu_ms_per_verified"], 1900, state)
            self.assertGreater(measured["peak_working_set"], 150 * MIB, state)
        self.assertLess(summary["idle"]["test", "T01"]["working_set"], 100 * MIB)
        self.assertEqual(
            summarize([session], [first, trial("cold", *second)])["problems"],
            ["trial 2: marked cold, but the model already ran earlier in the session"],
        )

    def test_a_program_named_howl_is_howl(self):
        howl, env = self.named_python("howl-tray.exe")
        self.ran = self.profile(command=[howl, "-c", HOLD.format(mib=50, seconds=1)], env=env)
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        session = json.loads(self.out.read_text())
        self.assertGreater(max(s["roles"]["howl"]["working_set"] for s in session["samples"] if "howl" in s["roles"]), 50 * MIB)

    def test_the_exit_code_of_the_program_is_passed_on(self):
        session = self.measure("raise SystemExit(7)")
        self.assertEqual((self.ran.returncode, session["ended"], session["exit_code"]), (7, "exit", 7))

    def test_a_timeout_is_a_failure_and_leaves_nothing_running(self):
        alive = self.folder / "alive"
        code = "import pathlib, time\n" \
            f"while True:\n pathlib.Path({str(alive)!r}).write_text(str(time.time()))\n time.sleep(0.05)\n"
        session = self.measure(spawn(code), "--timeout", "3")
        self.assertEqual((self.ran.returncode, session["ended"], session["exit_code"]), (124, "timeout", None))
        last = alive.read_text()
        time.sleep(0.5)
        self.assertEqual(alive.read_text(), last)

    def test_a_planned_stop_is_not_a_failure(self):
        session = self.measure(HOLD.format(mib=1, seconds=60), "--stop-after", "2")
        self.assertEqual((self.ran.returncode, session["ended"]), (0, "stopped"))
        self.assertAlmostEqual(session["samples"][-1]["at_ms"], 2000, delta=500)

    def test_a_missing_program_writes_no_session(self):
        ran = self.profile(command=[self.folder / "Priya.exe"])
        self.assertEqual(ran.returncode, 2)
        self.assertFalse(self.out.exists())

    def test_an_earlier_session_is_never_overwritten(self):
        self.out.write_text("earlier")
        started = self.folder / "started"
        ran = self.profile(command=[sys.executable, "-c", f"open({str(started)!r}, 'w')"])
        self.assertEqual((ran.returncode, self.out.read_text(), started.exists()), (2, "earlier", False))

    def test_the_session_holds_no_command_path_name_or_output(self):
        self.measure("print('email Priya the salary sheet')")
        saved = self.out.read_text().lower()
        for private in ("priya", "python", "\\\\", ".exe", os.environ["COMPUTERNAME"].lower()):
            self.assertNotIn(private, saved)

    def test_a_session_and_its_trials_make_a_report(self):
        howl, env = self.named_python("howl-tray.exe")
        self.ran = self.profile(command=[howl, "-c", BURN.format(seconds=1)], env=env)
        self.assertEqual(self.ran.returncode, 0, self.ran.stderr)
        session = json.loads(self.out.read_text())
        trials = self.folder / "trials.jsonl"
        end = session["started_unix_ms"] + session["samples"][-1]["at_ms"]
        trials.write_text(json.dumps(
            {"label": "test", "case": "T01", "state": "cold", "verified": True, "ended_unix_ms": end}
        ))
        ran = subprocess.run(
            [sys.executable, "-B", TOOL, "report", self.out, "--trials", trials],
            capture_output=True, text=True, encoding="utf-8", timeout=60,
        )
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertIn("| test | cold | 1/1 |", ran.stdout)


if __name__ == "__main__":
    unittest.main()
