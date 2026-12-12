from pathlib import Path
import sys
import unittest

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from puppets import CELL, characters, expression, loose_figures, first_row, outside_bubbles, protection, reading_order, rig, scene_line, scene_panels


class Puppets(unittest.TestCase):
    W, H = 300, 400

    def test_faces_pair_with_bodies_and_faceless_bodies_still_move(self):
        faces = [(.9, (100, 50, 140, 90))]
        bodies = [(.8, (80, 40, 170, 300)), (.7, (200, 60, 260, 330))]
        chars = characters(faces, bodies, self.W, self.H)
        self.assertEqual(len(chars), 2)
        self.assertEqual(sum(c["seen"] for c in chars), 1)
        back = next(c for c in chars if not c["seen"])
        self.assertEqual(back["body"], (200, 60, 260, 330))
        self.assertLess(back["face"][3], 120)  # Head at the top of the body.

    def test_rig_avoids_lettering_and_fits_whole_cells(self):
        char = {"face": (100, 50, 140, 90), "body": (80, 40, 170, 300), "seen": True}
        silhouette = np.ones((self.H, self.W), np.float32)
        free = rig(char, self.W, self.H, silhouette, np.zeros((self.H, self.W), np.float32))
        (x, y, w, h), head, body, pivot, scale = free
        self.assertEqual((w % CELL, h % CELL), (0, 0))
        self.assertEqual(head.shape, (h // CELL, w // CELL))
        self.assertGreater(head.max(), 200)
        covered = rig(char, self.W, self.H, silhouette, np.ones((self.H, self.W), np.float32))
        self.assertIsNone(covered)

    def test_protection_and_scene_line(self):
        mask = np.ones((20, 30), bool)
        p = protection([(.9, (110, 210, 30, 20), mask)], (100, 200), (60, 60))
        self.assertGreater(p[15, 20], .9)
        self.assertEqual(p[55, 55], 0)
        head = np.full((2, 3), 255, np.uint8)
        line = scene_line([("calm", (10, 20, 12, 8), head, head, (6, 4), 100)],
                          [("hop", (40, 20, 8, 8), 2, 2, "f")])
        self.assertTrue(line.startswith("SCENE 10 20 38 8 | P calm 0 0 12 8 3 2 ffffffffffff"))
        self.assertIn("| S hop 30 0 8 8 2 2 f 150", line)
        self.assertIsNone(scene_line([], []))

    def test_bottom_padding_cannot_exceed_the_panel_masks(self):
        from puppets import lower_body_rig
        mask = np.ones((self.H, self.W), np.float32)
        body = (24, 0, 276, 385)
        for segment in (None, (150, 305, 150, 399, 23)):
            with self.subTest(segment=segment):
                rect, head, weights, _, _ = lower_body_rig(
                    body, self.W, self.H - 60, mask, np.zeros_like(mask), segment)
                x, y, w, h = rect
                self.assertLessEqual(y + h, self.H if segment else self.H - 60)
                self.assertEqual(head.shape, (h // CELL, w // CELL))
                self.assertEqual(head.shape, weights.shape)


class Expressions(unittest.TestCase):
    def test_tags_choose_the_motion(self):
        self.assertEqual(expression({"smile": .75, ":d": .43}), "happy")
        self.assertEqual(expression({"smile": .7, "sweatdrop": .5}), "nervous")  # awkward laugh
        self.assertEqual(expression({"surprised": .42, "blush": .28}), "surprised")
        self.assertEqual(expression({"anger_vein": .5, "smile": .8}), "angry")
        self.assertEqual(expression({"shaded_face": .71}), "sad")
        self.assertEqual(expression({"smile": .3, "sweatdrop": .2}), "calm")
        self.assertEqual(expression({}), "calm")
        self.assertEqual(expression({"blush": .8, "smile": .6, "sweat": .5}), "flushed")
        self.assertEqual(expression({"blush": .4, "smile": .6}), "happy")
        self.assertEqual(expression({"blush": .8, "embarrassed": .55}), "shy")
        self.assertEqual(expression({"blush": .8, "averting_eyes": .6}), "shy")
        self.assertEqual(expression({"looking_to_the_side": .9}), "calm")
        self.assertEqual(expression({"blush": .8, "laughing": .65}), "laugh")
        self.assertEqual(expression({"trembling": .7}), "twitch")
        self.assertEqual(expression({"blush": .8, "wince": .33, "tears": .82}), "twitch")
        self.assertEqual(expression({"blush": .8, "tears": .82, "one_eye_closed": .9}), "flushed")

    def test_figures_outside_panels_get_their_own_box(self):
        panels = [(0, 0, 500, 400)]
        faces = [(.9, (100, 100, 160, 160)), (.87, (700, 300, 900, 520)), (.2, (1200, 50, 1250, 100))]
        bodies = [(.88, (650, 330, 1000, 900)), (.9, (90, 90, 300, 390))]
        boxes = loose_figures(panels, faces, bodies, 1400, 1000)
        self.assertEqual(boxes, [(650, 300, 1000, 900)])  # body joined with the head above it
        self.assertEqual(loose_figures(panels, [(.9, (700, 300, 760, 360))], [], 1400, 1000), [(670, 288, 790, 450)])
        self.assertEqual(loose_figures(panels, [], [(.9, (650, 330, 700, 380))], 1400, 1000), [])  # too small


class Layout(unittest.TestCase):
    def test_parent_and_inset_faces_each_have_their_own_area(self):
        parent, inset = (0, 0, 800, 800), (550, 0, 760, 520)
        right = (805, 0, 1200, 800)
        faces = [(.77, (160, 150, 390, 400)), (.75, (600, 20, 690, 140))]
        self.assertEqual(scene_panels([parent, inset, right], faces, [(.88, parent)], 1200, 800),
                         ([right, inset, (0, 0, 550, 800)], {(0, 0, 550, 800)}))
        # With only an inset actor, the surrounding panel stays still.
        self.assertEqual(scene_panels([parent, inset, right], faces[1:], [], 1200, 800), ([right, inset], set()))

    def test_reading_order_right_page_first_rows_right_to_left(self):
        W, H = 2000, 1400
        panels = [(1050, 50, 1500, 400), (1550, 50, 1950, 400), (1050, 450, 1950, 900),
                  (50, 50, 950, 600), (60, 60, 500, 300)]  # last one is nested in a larger panel? no: contained
        order = reading_order(panels, W, H)
        self.assertEqual(order[:3], [(1550, 50, 1950, 400), (1050, 50, 1500, 400), (1050, 450, 1950, 900)])
        self.assertNotIn((50, 50, 950, 600), order)  # contains another panel
        self.assertIn((60, 60, 500, 300), order)

    def test_first_row_of_the_right_page(self):
        order = [(1550, 50, 1950, 400), (1050, 50, 1500, 400), (1050, 450, 1950, 900), (500, 50, 950, 400)]
        self.assertEqual(first_row(order, 2000, 1400), 2)
        self.assertEqual(first_row([], 2000, 1400), 1)

    def test_sounds_inside_balloons_are_dialogue(self):
        balloon = (.9, (0, 0, 50, 50), np.ones((50, 50), bool))
        sounds = [(.8, (10, 10, 10, 10), np.ones((10, 10), bool)), (.8, (60, 10, 10, 10), np.ones((10, 10), bool))]
        kept = outside_bubbles(sounds, [balloon])
        self.assertEqual([k[1][0] for k in kept], [60])


if __name__ == "__main__":
    unittest.main()
