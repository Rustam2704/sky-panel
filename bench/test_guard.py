"""Guard tests for the Rust-panel bench driver (equivalent of tests/test_kwin_bench_guard.py for tests/panel_rust_bench/run.sh):
the driver must refuse to run without tools/kwin-bench and without the bench boundary, and the trace parser must handle both
WAYLAND_DEBUG formats. No KDE binary is started."""
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
LIB = HERE / "lib"
sys.path.insert(0, str(LIB))
import wlcheck  # noqa: E402
import wlparse  # noqa: E402


class DriverGuardTest(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="panel-rust-bench-guard-", dir="/tmp")
        self.addCleanup(self.temp.cleanup)

    def copy_tree(self, with_bench):
        root = Path(self.temp.name) / "repo"
        shutil.copytree(HERE, root / "sky-panel" / "bench", ignore=shutil.ignore_patterns("__pycache__"))
        (root / "setup" / "tools").mkdir(parents=True)
        if with_bench:
            (root / "setup" / "tools" / "kwin-bench").write_text("#!/bin/sh\nexit 0\n")
            (root / "setup" / "tools" / "kwin-bench").chmod(0o755)
        return root / "sky-panel" / "bench" / "run.sh"

    def run_driver(self, script, *args, env=None):
        return subprocess.run([str(script), *args], capture_output=True, text=True, timeout=20,
                              env=env or dict(os.environ))

    def test_refuses_without_kwin_bench(self):
        result = self.run_driver(self.copy_tree(with_bench=False), "smoke")
        self.assertEqual(result.returncode, 2, result.stderr)
        self.assertIn("tools/kwin-bench is required", result.stderr)

    def test_rejects_unknown_scenario_and_bad_outputs(self):
        script = self.copy_tree(with_bench=True)
        for args in (("nope",), ("smoke", "--outputs", "3"), ("smoke", "extra"), ()):
            with self.subTest(args=args):
                result = self.run_driver(script, *args)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn("usage:", result.stderr)

    def test_inner_refuses_outside_the_boundary(self):
        script = HERE / "run.sh"
        base = dict(os.environ, PANEL_BENCH_INSIDE="1", PANEL_BENCH_SCENARIO="smoke")
        live = dict(base, DBUS_SESSION_BUS_ADDRESS=f"unix:path=/run/user/{os.getuid()}/bus")
        result = self.run_driver(script, env=live)
        self.assertEqual(result.returncode, 125, result.stderr)
        self.assertIn("private D-Bus required", result.stderr)
        private = dict(base, DBUS_SESSION_BUS_ADDRESS="unix:path=/tmp/dbus-fake", KWIN_BENCH_SCRIPT="/bin/true",
                       XDG_RUNTIME_DIR="/tmp/not-a-bench/runtime")
        result = self.run_driver(script, env=private)
        self.assertEqual(result.returncode, 125, result.stderr)
        self.assertIn("kwin-bench boundary required", result.stderr)

    def test_driver_never_starts_kde_binaries_outside_the_bench_branch(self):
        text = (HERE / "run.sh").read_text()
        outer = text.split("inside the bench (kwin-bench session script)", 1)[0]
        code = "\n".join(l for l in outer.splitlines() if not l.lstrip().startswith("#"))
        for pattern in (r"\bkwin_wayland\b", r"(^|[;&|(]\s*)plasmashell\s", r"\bpkill\b", r"\bkillall\b", r"/bus\b"):
            self.assertIsNone(re.search(pattern, code, re.M), pattern)

    def test_driver_asks_the_live_session_only_whether_bench_units_are_left(self):
        # The bench's units are units of the user's systemd, and only it can say whether one is left after a run. The driver
        # names the owner's runtime folder once, and uses it for nothing but read-only questions to that systemd.
        text = (HERE / "run.sh").read_text()
        outer = text.split("inside the bench (kwin-bench session script)", 1)[0]
        code = "\n".join(l for l in outer.splitlines() if not l.lstrip().startswith("#"))
        self.assertEqual([l.strip() for l in code.splitlines() if "/run/user" in l], ["user_bus=/run/user/$(id -u)"])
        uses = re.findall(r"[A-Za-z_]*=?\$\{?user_bus\b[^|;&)]*", code)
        self.assertEqual(len(uses), code.count("user_bus") - 1, uses)
        self.assertTrue(uses)
        for use in uses:
            self.assertRegex(use, r"^XDG_RUNTIME_DIR=\$user_bus systemctl --user (is-active|list-units) ", use)


RS_LOG = """\
[ 123456.789][rs] -> wl_display@1.get_registry(wl_registry@2)
[ 123456.790][rs] <- wl_registry@2.global(1, "wl_compositor", 6)
[ 123456.791][rs] -> wl_registry@2.bind(1, "wl_compositor", 6, wl_compositor@3)
[ 123456.792][rs] -> wl_compositor@3.create_surface(wl_surface@4)
[ 123456.793][rs] -> zwlr_layer_shell_v1@5.get_layer_surface(zwlr_layer_surface_v1@6, wl_surface@4, wl_output@7, 2, "dock")
[ 123456.794][rs] -> zwlr_layer_surface_v1@6.set_anchor(13)
[ 123456.795][rs] -> zwlr_layer_surface_v1@6.set_size(0, 47)
[ 123456.796][rs] -> zwlr_layer_surface_v1@6.set_exclusive_zone(47)
[ 123456.797][rs] -> zwlr_layer_surface_v1@6.set_exclusive_edge(1)
[ 123456.798][rs] -> zwlr_layer_surface_v1@6.set_margin(0, 0, 0, 0)
[ 123456.799][rs] -> zwlr_layer_surface_v1@6.set_keyboard_interactivity(0)
[ 123456.800][rs] <- zwlr_layer_surface_v1@6.configure, (7, 1440, 47)
[ 123456.801][rs] -> wl_compositor@3.create_region(wl_region@8)
[ 123456.802][rs] -> wl_region@8.add(0, 0, 1440, 47)
[ 123456.803][rs] -> wl_surface@4.set_input_region(wl_region@8)
[ 123456.804][rs] -> wp_viewporter@9.get_viewport(wp_viewport@10, wl_surface@4)
[ 123456.805][rs] -> wp_viewport@10.set_destination(1440, 47)
"""
LW_LOG = """\
[12:49:05.237283] {Default Queue}  -> wl_display#1.get_registry(new id wl_registry#2)
[12:49:05.237284] {Default Queue}  -> wl_compositor#3.create_surface(new id wl_surface#4)
[12:49:05.237285] {Default Queue}  -> zwlr_layer_shell_v1#5.get_layer_surface(new id zwlr_layer_surface_v1#6, wl_surface#4, wl_output#7, 2, "dock")
[12:49:05.237286] {Default Queue}  -> zwlr_layer_surface_v1#6.set_anchor(14)
[12:49:05.237287] {Default Queue}  -> zwlr_layer_surface_v1#6.set_size(0, 47)
"""


class ParserTest(unittest.TestCase):
    def write(self, text):
        path = Path(self.id().replace(".", "_") + ".log")
        d = tempfile.mkdtemp(prefix="wlcheck-", dir="/tmp")
        self.addCleanup(shutil.rmtree, d, True)
        path = Path(d) / path.name
        path.write_text(text)
        return str(path)

    def test_rust_format_passes_r5_rows(self):
        log = self.write(RS_LOG)
        panels = [d for d in wlcheck.layer_surfaces(log) if d["namespace"] == "dock"]
        self.assertEqual(len(panels), 1)
        self.assertEqual(wlcheck.check(log, str(LIB / "r5-rows.json"), None, 1), 0)
        self.assertEqual(wlparse.CLOCK[0], "rs")

    def test_wrong_values_and_counts_fail(self):
        log = self.write(RS_LOG.replace("set_anchor(13)", "set_anchor(14)"))
        self.assertEqual(wlcheck.check(log, str(LIB / "r5-rows.json"), None, 1), 1)
        log = self.write(RS_LOG)
        self.assertEqual(wlcheck.check(log, str(LIB / "r5-rows.json"), None, 2), 1)
        self.assertEqual(wlcheck.check(log, str(LIB / "r5-rows.json"), "other-namespace", None), 1)

    def test_libwayland_format(self):
        log = self.write(LW_LOG)
        panels = wlcheck.layer_surfaces(log)
        self.assertEqual((panels[0]["anchor"], panels[0]["size"], panels[0]["layer"]), (14, [0, 47], 2))
        self.assertEqual(wlparse.CLOCK[0], "wall")

    def test_real_rust_client_log_parses(self):
        # a real wayland-rs client log (R3 of 04.11), kept with the tests since 19.11 (was under work/)
        real = LIB / "fixtures/lnp-dock-wldebug-nested-kwin.log"
        panels = wlcheck.layer_surfaces(str(real))
        self.assertEqual([(d["namespace"], d["layer"], d["anchor"]) for d in panels], [("lnp-dock", 2, 2)])
        self.assertEqual(wlparse.CLOCK[0], "rs")

    def test_r5_oracle_passes_its_own_rows(self):
        # plasmashell's own wire log of R5 (04.11), kept with the tests since 19.11 (was under work/)
        oracle = LIB / "fixtures/push-plasmashell.log"
        self.assertEqual(wlcheck.check(str(oracle), str(LIB / "r5-rows.json"), None, 2), 0)


class SurfaceCheckTest(unittest.TestCase):
    """surfacecheck.py (plan 1.1) on a real sky-panel trace captured in the bench (2 outputs, scale 1.0 and 1.4). Captured again 07.12.2026
    (`bench/run.sh surface`, cut before the bench's teardown): the trace of 04.11 predates the glove cursor (set_shape, no set_cursor)."""
    FIXTURE = LIB / "fixtures" / "sky-panel-1.1-surface.wl.log"

    def run_check(self, path, *extra):
        return subprocess.run([sys.executable, "-I", str(LIB / "surfacecheck.py"), str(path), "--outputs", "2", *extra],
                              capture_output=True, text=True, timeout=30)

    def test_real_trace_passes(self):
        r = self.run_check(self.FIXTURE, "--expect-scales", "120,168", "--expect-cursor")
        self.assertEqual(r.returncode, 0, r.stdout)
        self.assertIn("SURFACECHECK PASS", r.stdout)

    def test_mutations_fail(self):
        text = self.FIXTURE.read_text()
        for old, new in (("1441, 66, 5764", "1440, 66, 5760"), ("set_bottom_offset(10.0000)", "set_bottom_offset(40.0000)"),
                         ("set_location(1)", "set_location(3)"), ("set_blur_region", "set_input_region")):
            with tempfile.TemporaryDirectory(dir="/tmp") as d:
                p = Path(d) / "m.log"
                p.write_text(text.replace(old, new))
                r = self.run_check(p)
                self.assertEqual(r.returncode, 1, f"{old}: {r.stdout[-400:]}")


if __name__ == "__main__":
    unittest.main()
