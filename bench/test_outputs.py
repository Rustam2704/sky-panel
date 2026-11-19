"""Guard tests for lib/outputscheck.py (plan steps 1.2 / 1.8): the checker passes on REAL sky-panel traces recorded in the bench and
fails on mutations of them (negative controls). No KDE binary is started.
Fixtures: lib/fixtures/sky-panel-1.2-outputs.wl.log (scenario `outputs`, 779 lines: lines 179 = both outputs, 236 = only Virtual-0,
330 = only Virtual-1 after the internal Virtual-0 went away), sky-panel-1.8-crash-run{1,2}.wl.log (scenario `crash`, run 1 and the
run after kill -9)."""
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
LIB = HERE / "lib"
FIX = LIB / "fixtures"
OUTPUTS = FIX / "sky-panel-1.2-outputs.wl.log"
RUN1 = FIX / "sky-panel-1.8-crash-run1.wl.log"
RUN2 = FIX / "sky-panel-1.8-crash-run2.wl.log"
BOTH = "Virtual-0:main,Virtual-1:copy"
RUN2_LIVE = 231   # last line before the SIGTERM shutdown of run 2


def check(*args):
    with tempfile.TemporaryDirectory(prefix="outputscheck-split-", dir="/tmp") as tmp:
        if args[0] in ("state", "fingerprint"):
            events, wire = Path(tmp) / "events.log", Path(tmp) / "wire.log"
            ev, wl = [], []
            for i, line in enumerate(Path(args[1]).read_text().splitlines(), 1):
                if "sky-panel: event=" in line:
                    ev.append(f"[{i}.000] {line[line.index('sky-panel: event='):]}\n")
                elif line.startswith('['):
                    wl.append(f"[{i}.000]{line.split(']', 1)[1]}\n")
            events.write_text(''.join(ev)); wire.write_text(''.join(wl))
            if args[0] == "state":
                args = (args[0], events, wire, (int(args[2]) + 1) * 1000, *args[3:])
            elif len(args) > 2:
                args = (args[0], events, wire, (int(args[2]) + 1) * 1000, *args[3:])
            else:
                args = (args[0], events, wire)
        r = subprocess.run([sys.executable, str(LIB / "outputscheck.py"), *map(str, args)], capture_output=True, text=True, timeout=60,
                           env={k: v for k, v in os.environ.items() if k != "SKY_PANEL_NAMESPACE"})
        return r.returncode, r.stdout


class StateTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="outputscheck-", dir="/tmp")
        self.addCleanup(self.tmp.cleanup)

    def mutated(self, source, fn):
        text = fn(Path(source).read_text())
        path = Path(self.tmp.name) / "mutated.log"
        path.write_text(text)
        return path

    def test_real_trace_passes_at_each_moment(self):
        for upto, expect, clam in ((179, BOTH, "false"), (236, "Virtual-0:main", "false"), (330, "Virtual-1:copy", "true"), (779, BOTH, "false")):
            with self.subTest(upto=upto):
                rc, out = check("state", OUTPUTS, upto, "--expect", expect, "--clamshell", clam)
                self.assertEqual(rc, 0, out)
                self.assertIn("OUTPUTSCHECK PASS", out)

    def test_wrong_expectations_fail(self):
        for upto, expect, clam in (
            (179, "Virtual-0:copy,Virtual-1:copy", None),      # role wrong
            (179, "Virtual-0:main", None),                      # a panel too many
            (236, BOTH, None),                                  # a panel missing
            (330, "Virtual-1:copy", "false"),                   # clamshell must be true
            (330, "Virtual-0:main,Virtual-1:copy", None),       # the removed internal output still expected
        ):
            with self.subTest(upto=upto, expect=expect):
                args = ["state", OUTPUTS, upto, "--expect", expect] + (["--clamshell", clam] if clam else [])
                rc, out = check(*args)
                self.assertEqual(rc, 1, out)
                self.assertIn("OUTPUTSCHECK FAIL", out)

    def test_panel_claiming_a_name_the_wire_does_not_have_fails(self):
        # the wl_output of the first panel is announced as another connector: the events still say Virtual-0, the wire says Virtual-9
        bad = self.mutated(OUTPUTS, lambda t: t.replace('wl_output@15.name, (Some("Virtual-0"))', 'wl_output@15.name, (Some("Virtual-9"))', 1))
        rc, out = check("state", bad, 179, "--expect", BOTH)
        self.assertEqual(rc, 1, out)
        self.assertRegex(out, r"wire: live dock layer surfaces.*FAIL")

    def test_missing_remove_event_or_roster_fails(self):
        bad = self.mutated(OUTPUTS, lambda t: re.sub(r"<6>sky-panel: event=panel-remove panel=2 .*\n", "", t, count=1))
        rc, out = check("state", bad, 236, "--expect", "Virtual-0:main")
        self.assertEqual(rc, 1, out)
        self.assertRegex(out, r"events: panel-add minus panel-remove.*FAIL")
        none = self.mutated(OUTPUTS, lambda t: re.sub(r"<6>sky-panel: event=outputs .*\n", "", t))
        rc, out = check("state", none, 179, "--expect", BOTH)
        self.assertEqual(rc, 1, out)

    def test_unnamed_output_fails(self):
        bad = self.mutated(OUTPUTS, lambda t: re.sub(r"\[[^\]]*\]\[rs\] <- wl_output@15\.name.*\n", "", t, count=1))
        rc, out = check("state", bad, 179, "--expect", BOTH)
        self.assertEqual(rc, 1, out)


class FingerprintTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="outputscheck-", dir="/tmp")
        self.addCleanup(self.tmp.cleanup)

    def fp(self, log, name, upto=None):
        # run 2 of the crash scenario was stopped by SIGTERM after its fingerprint was taken: look at it before the destroy requests
        rc, out = check("fingerprint", log, *([upto] if upto else []))
        self.assertEqual(rc, 0, out)
        path = Path(self.tmp.name) / name
        path.write_text(out)
        return path

    def test_run_after_kill_has_the_same_surfaces(self):
        a, b = self.fp(RUN1, "a.json"), self.fp(RUN2, "b.json", RUN2_LIVE)
        data = json.loads(a.read_text())
        self.assertEqual(sorted(data), ["Virtual-0", "Virtual-1"])
        self.assertEqual(data["Virtual-1"]["exclusive_zone"], 47)
        self.assertEqual(data["Virtual-1"]["buffer"][0], -(-data["Virtual-1"]["configure"][0] * data["Virtual-1"]["scale120"] // 120))
        rc, out = check("same", a, b)
        self.assertEqual(rc, 0, out)
        self.assertIn("FINGERPRINT SAME", out)

    def test_any_changed_surface_value_is_a_difference(self):
        a = self.fp(RUN1, "a.json")
        for old, new in (("set_exclusive_zone(47)", "set_exclusive_zone(40)"), ("set_size(0, 47)", "set_size(0, 46)")):
            with self.subTest(old=old):
                p = Path(self.tmp.name) / "run2-mutated.log"
                p.write_text(RUN2.read_text().replace(old, new))
                rc, out = check("same", a, self.fp(p, "m.json", RUN2_LIVE))
                self.assertEqual(rc, 1, out)
                self.assertIn("FINGERPRINT DIFFERENT", out)

    def test_a_missing_panel_is_a_difference(self):
        a = self.fp(RUN1, "a.json")
        # run 2 stops before its second panel exists: only the first output has a surface
        first_only = Path(self.tmp.name) / "short.log"
        lines = RUN2.read_text().splitlines(keepends=True)
        cut = next(i for i, l in enumerate(lines) if "get_layer_surface" in l and "wl_output@16" in l)
        first_only.write_text("".join(lines[:cut]))
        rc, out = check("same", a, self.fp(first_only, "s.json"))
        self.assertEqual(rc, 1, out)


if __name__ == "__main__":
    unittest.main()
