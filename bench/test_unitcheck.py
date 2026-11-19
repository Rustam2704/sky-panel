"""Guard tests for lib/unitcheck.py flap analysis. No systemd or KDE binary is started."""
import importlib.util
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


if __name__ == "__main__":
    unittest.main()
