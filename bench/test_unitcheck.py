"""Guard tests for lib/unitcheck.py (plan step 5.5): the flap analysis on the events recorded in the `unit` scenario (05.11) and the
un-mixing of the two stderr writers (panel events inside libwayland's debug lines). No systemd, no KDE binary is started."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("unitcheck", Path(__file__).resolve().parent / "lib" / "unitcheck.py")
uc = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(uc)

BASE = "Virtual-0=47,Virtual-1=47"
EVENTS = [  # a real run: kill at 1793873167037.5; docks removed +9.5 ms, work area released +10.5, docks back +380.5
    (1793873159889, "add", "-", "Virtual-0", "Virtual-0=47,Virtual-1=0"),
    (1793873159890, "add", "-", "Virtual-1", BASE),
    (1793873167047, "remove", "-", "Virtual-0", BASE),
    (1793873167048, "remove", "-", "Virtual-1", BASE),
    (1793873167048, "remove-settled", "-", "-", "Virtual-0=0,Virtual-1=0"),
    (1793873167417, "add", "-", "Virtual-0", "Virtual-0=47,Virtual-1=0"),
    (1793873167418, "add", "-", "Virtual-1", BASE),
]


class FlapTest(unittest.TestCase):
    def test_numbers(self):
        r = uc.analyse_flap(EVENTS, 1793873167037.5, BASE)
        self.assertEqual((r["gone_ms"], r["released_ms"], r["back_ms"]), (9.5, 10.5, 380.5))
        self.assertEqual((r["flap_ms"], r["docks_gap_ms"]), (370.0, 371.0))

    def test_no_release_seen(self):
        r = uc.analyse_flap([e for e in EVENTS if e[1] != "remove-settled"], 1793873167037.5, BASE)
        self.assertEqual(r["released_ms"], 379.5)   # without the settle sample the first differing areas are the first add (Virtual-1=0)
        self.assertIsNotNone(r["back_ms"])

    def test_no_events_after_kill(self):
        r = uc.analyse_flap(EVENTS[:2], 1793873167037.5, BASE)
        self.assertEqual(r, {"gone_ms": None, "released_ms": None, "back_ms": None, "flap_ms": None, "docks_gap_ms": None})


class UnmixTest(unittest.TestCase):
    def run_unmix(self, text):
        with tempfile.TemporaryDirectory() as tmp:
            source, target = Path(tmp) / "in.log", Path(tmp) / "out.log"
            source.write_text(text)
            uc.unmix(str(source), str(target))
            return target.read_text()

    def test_event_inside_the_request_text(self):
        got = self.run_unmix("[1.5][rs] -> zwlr_layer_surface_v1@42.set_exclusive_edge(1)sky-panel: event=x a=b\n[2.5][rs] -> next()\n")
        self.assertEqual(got, "sky-panel: event=x a=b\n[1.5][rs] -> zwlr_layer_surface_v1@42.set_exclusive_edge(1)\n[2.5][rs] -> next()\n")

    def test_event_after_the_timestamp(self):
        got = self.run_unmix("[1.5][rs]sky-panel: event=x a=b\n -> wp_viewporter@8.get_viewport(a, b)\n")
        self.assertEqual(got, "sky-panel: event=x a=b\n[1.5][rs] -> wp_viewporter@8.get_viewport(a, b)\n")

    def test_clean_lines_unchanged(self):
        text = "sky-panel: event=y\n[1.5][rs] -> a.b(1)\n"
        self.assertEqual(self.run_unmix(text), text)


if __name__ == "__main__":
    unittest.main()
