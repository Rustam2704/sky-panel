"""Tests for ordering the panel's separate event and Wayland logs."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / 'lib'))
from mergelog import MOD, merge


class MergeLogTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.events = Path(self.tmp.name) / 'panel.log'
        self.wire = Path(self.tmp.name) / 'wire.log'

    def merged(self, events, wire, **kwargs):
        self.events.write_text(events)
        self.wire.write_text(wire)
        return ''.join(merge(self.events, self.wire, **kwargs))

    def test_interleave_ties_and_unstamped_wire_line(self):
        got = self.merged('[  1.001] event one\n[  1.003] event two\n',
                          '[  1.000][rs] wire one\npanic detail\n[  1.001][rs] wire tie\n[  1.002][rs] wire two\n')
        self.assertEqual(got, '[  1.000][rs] wire one\npanic detail\n[  1.001][rs] wire tie\n'
                              '[  1.001] event one\n[  1.002][rs] wire two\n[  1.003] event two\n')

    def test_wrap(self):
        got = self.merged('[4294967.294] event before\n[  0.001] event after\n',
                          '[4294967.293][rs] wire before\n[  0.000][rs] wire after\n')
        self.assertEqual(got.splitlines(), ['[4294967.293][rs] wire before', '[4294967.294] event before',
                                             '[  0.000][rs] wire after', '[  0.001] event after'])

    def test_after_us_and_cli(self):
        events = '[  1.001] event one\n[  1.003] event two\n'
        wire = '[  1.000][rs] wire one\n[  1.002][rs] wire two\n'
        got = self.merged(events, wire, after_us=MOD * 2 + 1002)
        self.assertEqual(got, '[  1.002][rs] wire two\n[  1.003] event two\n')
        out = subprocess.check_output([sys.executable, str(Path(__file__).resolve().parent / 'lib' / 'mergelog.py'),
                                       str(self.events), str(self.wire), '--after-us', str(MOD * 2 + 1002)], text=True)
        self.assertEqual(out, got)


if __name__ == '__main__':
    unittest.main()
