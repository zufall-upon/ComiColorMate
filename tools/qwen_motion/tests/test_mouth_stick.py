from pathlib import Path
import sys
import unittest

import numpy as np
from PIL import Image, ImageDraw

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from puppets import _shaft_coverage, clipped_bar, mouth_stick


FACE = (75, 65, 175, 165)
LIPS = np.array([125., 139.])


def drawing(tip, diameter, *, contact=True, start=LIPS):
    """A rigid snack at the lips, or the same shape without the lip junction."""
    image = Image.new("RGB", (310, 270), "white")
    ink = ImageDraw.Draw(image)
    axis = np.array(tip) - start
    axis /= np.linalg.norm(axis)
    cross = np.array([-axis[1], axis[0]]) * diameter / 2
    if contact:
        # A lip arc wrapping around the near end.
        ink.line([tuple(start - 1.4 * cross), tuple(start - 6 * axis),
                  tuple(start + 1.4 * cross)], fill="black", width=3)
    ink.polygon([tuple(start - cross), tuple(tip - cross), tuple(tip + cross),
                 tuple(start + cross)], fill="#93654f")
    return image


class MouthStick(unittest.TestCase):
    def assert_shaft(self, tip, diameter, wide=False):
        tip = np.array(tip, dtype=float)
        prop = mouth_stick(drawing(tip, diameter), FACE, allow_wide=wide)
        self.assertIsNotNone(prop, (tip, diameter))
        x, y, tx, ty, radius = prop
        self.assertLess(np.hypot(x - LIPS[0], y - LIPS[1]), 7)
        self.assertLess(np.hypot(tx - tip[0], ty - tip[1]), 7)
        self.assertAlmostEqual(radius, diameter / 2, delta=3)

    def test_rigid_straw_in_both_directions_and_vertical(self):
        self.assert_shaft([206, 166], 6)
        self.assert_shaft([44, 169], 8)
        self.assert_shaft([127, 225], 7)

    def test_wide_straight_snack(self):
        self.assert_shaft([232, 149], 25, True)
        self.assert_shaft([227, 167], 35, True)

    def test_white_outlined_snack_on_monochrome_page(self):
        image = drawing(np.array([225., 139.]), 30)
        ink = ImageDraw.Draw(image)
        ink.rectangle((125, 124, 225, 154), fill="white", outline="black", width=2)
        prop = mouth_stick(image, FACE, allow_wide=True)
        self.assertIsNotNone(prop)
        self.assertAlmostEqual(prop[4], 15, delta=3)

    def test_internal_bevel_is_included_in_the_full_shaft(self):
        image = Image.new("RGB", (150, 90), "white")
        ink = ImageDraw.Draw(image)
        ink.rectangle((18, 18, 130, 53), fill="#824f3e")
        ink.rectangle((18, 38, 130, 53), fill="#5a382e")
        ink.rectangle((18, 36, 130, 37), fill="#c28b72")
        # The two strong bottom edges alone cover only the lower facet.
        x, y, tx, ty, radius = _shaft_coverage(image, (20., 46., 128., 46., 7.), 100.)
        self.assertAlmostEqual(y, 35.5, delta=2)
        self.assertAlmostEqual(ty, 35.5, delta=2)
        self.assertGreaterEqual(radius, 18)

    def test_clipped_bar_ends_at_visible_panel_edge(self):
        tip = np.array([177., 221.])
        frame = drawing(tip, 26).crop((0, 0, 253, 177))
        x, y, tx, ty, radius = clipped_bar(frame, FACE)
        self.assertLess(np.hypot(x - LIPS[0], y - LIPS[1]), 7.)
        end_x = LIPS[0] + (frame.height - 1 - LIPS[1]) * (tip[0] - LIPS[0]) / (tip[1] - LIPS[1])
        self.assertAlmostEqual(tx, end_x, delta=4.)
        self.assertEqual(ty, frame.height - 1)
        self.assertAlmostEqual(radius, 13, delta=3)
        # A bar ending inside the panel must not grow across blank paper.
        self.assertIsNone(clipped_bar(drawing(tip, 26), FACE))
        no_lip = drawing(tip, 26, contact=False).crop((0, 0, 253, 177))
        self.assertIsNone(clipped_bar(no_lip, FACE))
        thin = drawing(tip, 6).crop((0, 0, 253, 177))
        self.assertIsNone(clipped_bar(thin, FACE))

    def test_shaft_without_visible_lips_only_when_asked(self):
        tip = np.array([230., 154.])
        closed = drawing(tip, 32, contact=False)
        self.assertIsNone(mouth_stick(closed, FACE, allow_wide=True))
        x, y, tx, ty, radius = mouth_stick(closed, FACE, allow_wide=True, lips=False)
        self.assertLess(np.hypot(x - LIPS[0], y - LIPS[1]), 7)
        self.assertLess(np.hypot(tx - tip[0], ty - tip[1]), 7)
        # Lips do not make a shaft out of something that does not reach the mouth.
        far = drawing(tip, 32, contact=False, start=np.array([18., 138.]))
        self.assertIsNone(mouth_stick(far, FACE, allow_wide=True, lips=False))

    def test_near_misses(self):
        tip = np.array([230., 154.])
        for diameter in (6, 32):
            with self.subTest(diameter=diameter):
                self.assertIsNone(mouth_stick(drawing(tip, diameter, contact=False),
                                              FACE, allow_wide=True))
                self.assertIsNone(mouth_stick(drawing(tip, diameter, start=np.array([18., 138.])),
                                              FACE, allow_wide=True))
        self.assertIsNone(mouth_stick(drawing(tip, 32), FACE))
        self.assertIsNone(mouth_stick(drawing(tip, 6), (110, 120, 125, 142)))
        rounded = Image.new("RGB", (310, 270), "white")
        ink = ImageDraw.Draw(rounded)
        ink.ellipse((121, 117, 205, 178), fill="gray")
        self.assertIsNone(mouth_stick(rounded, FACE, allow_wide=True))
        flared = Image.new("RGB", (310, 270), "white")
        ink = ImageDraw.Draw(flared)
        ink.line([(122, 129), (119, 139), (122, 150)], fill="black", width=2)
        ink.polygon([(124, 131), (219, 98), (235, 149), (124, 145)], fill="gray")
        self.assertIsNone(mouth_stick(flared, FACE, allow_wide=True))


if __name__ == "__main__":
    unittest.main()
