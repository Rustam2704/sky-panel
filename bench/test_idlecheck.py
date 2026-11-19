"""lib/idlecheck.py (BENCH idle, plan step 1.4) against synthetic wayland-backend traces: a clean 60 ms fire + 1 s clock trace passes, and
each mutation that the scenario must catch fails: a whole-surface commit, damage outside the clock/fire rectangles, a fire commit
rate that is wrong, a frame request without a commit, a hidden panel that still commits. No KDE binary is started."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
CHECK = HERE / "lib" / "idlecheck.py"
E0 = 1_800_000_000.0
SCENE = ('<6>sky-panel: event=scene surface=30 output=Virtual-1 buffer=2880x66 dpr=1.4000 items=18 '
         'rects="cells=1297,5,1770,61 fire=1290,0,1370,60 clock=2684,11,2806,56"')


def stamp(epoch):
    us = int(epoch * 1e6) & 0xFFFFFFFF
    return f"[{us // 1000}.{us % 1000:03d}][rs]"


def commit(epoch, rect, frame=False):
    lines = [f"{stamp(epoch)} -> wl_surface@30.attach(wl_buffer@41, 0, 0)",
             f"{stamp(epoch + .0001)} -> wl_surface@30.damage_buffer({rect[0]}, {rect[1]}, {rect[2]}, {rect[3]})"]
    if frame:
        lines.append(f"{stamp(epoch + .0002)} -> wl_surface@30.frame(new id wl_callback@50)")
    lines.append(f"{stamp(epoch + .0003)} -> wl_surface@30.commit()")
    return lines


FIRE, CLOCK = (1290, 0, 80, 60), (2684, 11, 122, 45)


def trace(seconds=10, fire=True, clock=True, mutate=None):
    out = [SCENE]
    n = int(seconds / 0.06)
    for i in range(n if fire else 0):
        out += commit(E0 + 1 + i * 0.06, FIRE, frame=True)
    for s in range(seconds if clock else 0):
        out += commit(E0 + 1 + s + 0.008, CLOCK, frame=True)
    if mutate:
        out = mutate(out)
    return "\n".join(out) + "\n"


class IdleCheckTest(unittest.TestCase):
    def run_check(self, text, *args, seconds=10):
        with tempfile.NamedTemporaryFile("w", suffix=".log", dir="/tmp", delete=False) as f:
            f.write(''.join(line + '\n' for line in text.splitlines() if 'sky-panel: event=' not in line))
        self.addCleanup(Path(f.name).unlink)
        with tempfile.NamedTemporaryFile("w", suffix=".log", dir="/tmp", delete=False) as events:
            events.write(stamp(E0).replace('[rs]', '') + ' ' + SCENE.removeprefix('<6>') + '\n')
        self.addCleanup(Path(events.name).unlink)
        p = subprocess.run([sys.executable, "-I", str(CHECK), events.name, f.name, str(E0 + 1), str(E0 + 1 + seconds), *args], capture_output=True, text=True)
        return p.returncode, p.stdout

    def test_a_clean_trace_passes(self):
        rc, out = self.run_check(trace())
        self.assertEqual(rc, 0, out)
        self.assertIn("IDLECHECK_RESULT PASS", out)
        self.assertIn("kinds={'fire': 166, 'clock': 10}", out)

    def test_a_whole_surface_commit_fails(self):
        rc, out = self.run_check(trace(mutate=lambda t: t + commit(E0 + 5.5, (0, 0, 2880, 66))))
        self.assertEqual(rc, 1)
        self.assertIn("not the clock or the fire cell", out)

    def test_damage_outside_the_cells_fails(self):
        rc, out = self.run_check(trace(mutate=lambda t: t + commit(E0 + 5.5, (100, 0, 50, 40))))
        self.assertEqual(rc, 1, out)

    def test_a_wrong_fire_cadence_fails(self):
        rc, out = self.run_check(trace(fire=False))
        self.assertEqual(rc, 1)
        self.assertIn("fire commits", out)

    def test_a_missing_clock_second_fails(self):
        rc, out = self.run_check(trace(clock=False))
        self.assertEqual(rc, 1)
        self.assertIn("clock commits", out)

    def test_a_frame_request_without_a_commit_fails(self):
        lone = [f"{stamp(E0 + 5.5)} -> wl_surface@30.frame(new id wl_callback@51)"]
        for args in ((), ("--fire", "no")):
            rc, out = self.run_check(trace(fire=not args, mutate=lambda t: t + lone), *args)
            self.assertEqual(rc, 1, out)
            self.assertIn("frame requests", out)

    def test_fire_commits_fail_in_no_fire_mode(self):
        rc, out = self.run_check(trace(fire=True), "--fire", "no")
        self.assertEqual(rc, 1, out)
        self.assertIn("with the fire hidden", out)

    def test_clock_only_passes_in_no_fire_mode(self):
        rc, out = self.run_check(trace(fire=False), "--fire", "no")
        self.assertEqual(rc, 0, out)

    def test_hidden_means_no_request_at_all(self):
        rc, out = self.run_check(trace(fire=False, clock=False), "--fire", "hidden")
        self.assertEqual(rc, 0, out)
        rc, out = self.run_check(trace(fire=False, clock=True), "--fire", "hidden")
        self.assertEqual(rc, 1, out)

    def test_count_full_counts_whole_buffer_damage_and_commits_per_output(self):
        rc, out = self.run_check(trace(mutate=lambda t: t + commit(E0 + 5.5, (0, 0, 2880, 66))), "--count-full")
        self.assertEqual(rc, 0)
        self.assertIn("FULL_COMMITS=1 COMMITS=177", out)
        self.assertIn("OUTPUT_COMMITS Virtual-1=177", out)


if __name__ == "__main__":
    unittest.main()
