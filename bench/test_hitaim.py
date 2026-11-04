import os, sys, tempfile, unittest
sys.path.insert(0, os.path.join(os.path.dirname(__file__), "lib"))
import hitaim

HIT = 'sky-panel: event=hit-table surface=12 output=Virtual-0 areas="apple=0.00,4.00,62.00,39.00 wifi=100.00,4.00,60.50,39.00 clock=300.00,4.00,86.00,39.00"'
SCENE = "sky-panel: event=scene surface=12 output=Virtual-0 buffer=2880x66 dpr=1.4000 items=9 rects=\"cells=1400,10,2000,60 fire=1,2,3,4 clock=1,2,3,4\""


class Aim(unittest.TestCase):
    def test_centres(self):
        self.assertEqual(hitaim.centres(HIT), [("apple", 31.0, 23.5), ("wifi", 130.25, 23.5), ("clock", 343.0, 23.5)])

    def test_blank_point_is_in_no_area(self):
        x, y = hitaim.blank(HIT)
        self.assertFalse(any(rx <= x < rx + rw for _, rx, _, rw, _ in hitaim.areas(HIT)))

    def test_strip_centre_in_logical_px(self):
        self.assertEqual(hitaim.strip(SCENE, 1.4), (1700 / 1.4, 35 / 1.4))

    def test_last_line_of_the_output_wins(self):
        with tempfile.NamedTemporaryFile("w", suffix=".log", delete=False) as f:
            f.write(HIT.replace("apple=0.00", "apple=9.00") + "\n" + HIT + "\n" + HIT.replace("Virtual-0", "Virtual-1").replace("apple=0.00", "apple=7.00") + "\n")
        try:
            line = hitaim.last(f.name, "hit-table", "Virtual-0")
            self.assertIn("apple=0.00", line)
        finally:
            os.unlink(f.name)


if __name__ == "__main__":
    unittest.main()
