from pathlib import Path
import sys
import unittest

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from effects import CELL, sfx_cues


def glyph(x, y, w, h, score=.9):
    return score, (x, y, w, h), np.ones((h, w), bool)


class Onomatopoeia(unittest.TestCase):
    PANEL = (100, 50, 400, 300)

    def test_cue_covers_the_lettering_with_room_to_move(self):
        [(kind, (x, y, w, h), cols, rows, hexa)] = sfx_cues([glyph(200, 100, 40, 60)], self.PANEL)
        self.assertEqual(kind, "hop")
        self.assertTrue(x <= 100 and y <= 50 and x + w >= 140 and y + h >= 110)
        self.assertEqual((w % CELL, h % CELL), (0, 0))
        self.assertEqual((cols, rows), (w // CELL, h // CELL))
        self.assertEqual(len(hexa), -(-cols * rows // 4))
        self.assertIn("f", hexa)

    def test_large_lettering_pops_and_repeated_lettering_trembles(self):
        self.assertEqual(sfx_cues([glyph(150, 80, 150, 150)], self.PANEL)[0][0], "pop")
        cues = sfx_cues([glyph(120, 60, 20, 20), glyph(300, 60, 20, 20), glyph(120, 250, 20, 20)], self.PANEL)
        self.assertEqual({c[0] for c in cues}, {"shake"})

    def test_other_panels_and_colliding_neighbors(self):
        self.assertEqual(sfx_cues([glyph(600, 100, 40, 40)], self.PANEL), [])
        cues = sfx_cues([glyph(200, 100, 30, 30), glyph(232, 100, 30, 30)], self.PANEL)
        self.assertEqual(len(cues), 1)  # They move as one.
        x, y, w, h = cues[0][1]
        self.assertTrue(x <= 100 and x + w >= 162)

    def test_area_stays_inside_the_panel(self):
        [(_, (x, y, w, h), *_)] = sfx_cues([glyph(102, 52, 40, 40)], self.PANEL)
        self.assertTrue(x >= 0 and y >= 0 and x + w <= 400 and y + h <= 300)


if __name__ == "__main__":
    unittest.main()
