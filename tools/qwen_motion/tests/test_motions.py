from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from motions import breathe_regions, parse_motion


class MotionParsing(unittest.TestCase):
    def test_first_complete_subject_and_motion_can_start_early(self):
        self.assertIsNone(parse_motion("Fish swim", ended=False))
        for answer in ["Fish swim,", "Fish swim, lotus float"]:
            motion = parse_motion(answer, ended=False)
            self.assertEqual((motion.noun, motion.kind, motion.group), ("fish", "swim", True))
        self.assertEqual(parse_motion("Fish swim", ended=True).kind, "swim")

    def test_a_different_subject_or_unconfirmed_motion_stays_still(self):
        for text in [
            "The fishing rod is moving, as it is being pulled by the fish.",
            "The character holds the axe. Both hands are raised.",
            "There is a fish in the pond.", "The fish are not swimming.",
            "Fish swim?", "The fish might swim.", "The woman sits still.",
        ]:
            with self.subTest(text=text):
                self.assertIsNone(parse_motion(text, ended=True))

    def test_ground_only_the_entity_that_moves(self):
        for text, noun, kind in [
            ("The girl waves her hand.", "hand", "sway"),
            ("A man lifts his arm.", "arm", "lift"),
            ("The knight nods.", "head", "nod"),
            ("The blade glints.", "blade", "glint"),
            ("The water ripples.", "water ripple", "ripple"),
            ("The bobber bobs on the right.", "bobber", "bob"),
        ]:
            with self.subTest(text=text):
                cue = parse_motion(text, ended=True)
                self.assertEqual((cue.noun, cue.kind), (noun, kind))


class Breathing(unittest.TestCase):
    FACE = (.9, (80, 40, 40, 40))
    PERSON = (.5, (40, 30, 120, 260))  # Confirms a face, too unsure alone.

    def test_chest_below_a_visible_face_breathes(self):
        regions = breathe_regions([self.FACE], [self.PERSON], 200, 300)
        self.assertEqual(len(regions), 1)
        x, y, w, h = regions[0]
        self.assertLess(y, 40)  # A margin above the head.
        self.assertGreater(y + h, 110)  # Down to the chest.
        self.assertTrue(40 <= x and x + w <= 160)  # Inside the person.

    def test_partial_or_unconfirmed_figures_stay_still(self):
        self.assertEqual(breathe_regions([(.55, (80, 40, 40, 40))], [], 200, 300), [])  # bubble-like
        self.assertEqual(len(breathe_regions([(.7, (80, 40, 40, 40))], [], 200, 300)), 1)  # sure face
        self.assertEqual(breathe_regions([(.9, (80, 180, 40, 40))], [(.6, (40, 170, 120, 60))], 200, 230), [])
        self.assertEqual(breathe_regions([(.9, (0, 40, 40, 40))], [(.6, (0, 30, 80, 260))], 200, 300), [])
        self.assertEqual(breathe_regions([(.9, (90, 10, 8, 8))], [self.PERSON], 200, 300), [])  # tiny
        self.assertEqual(breathe_regions([(.9, (80, 40, 20, 60))], [self.PERSON], 200, 300), [])  # limb-like
        # A face near the bottom of a person box is not that person's head.
        self.assertEqual(breathe_regions([(.5, (80, 200, 40, 40))], [self.PERSON], 200, 400), [])

    def test_sure_upright_person_without_a_face_breathes(self):
        self.assertEqual(breathe_regions([], [(.7, (40, 30, 80, 240))], 200, 300), [(56, 30, 48, 156)])
        self.assertEqual(breathe_regions([], [(.45, (40, 30, 80, 240))], 200, 300), [])  # unsure
        self.assertEqual(breathe_regions([], [(.7, (10, 200, 180, 60))], 200, 300), [])  # lying

    def test_lettering_is_cut_out_of_the_area(self):
        free = breathe_regions([self.FACE], [(.6, self.PERSON[1])], 200, 300)[0]
        text = (.9, (free[0], free[1] + free[3] - 30, 30, 30))  # lower-left corner
        x, y, w, h = breathe_regions([self.FACE], [(.6, self.PERSON[1])], 200, 300, [text])[0]
        tx, ty, tw, th = text[1]
        self.assertFalse(x < tx + tw and tx < x + w and y < ty + th and ty < y + h)
        # Lettering across the face leaves the figure still.
        self.assertEqual(breathe_regions([self.FACE], [self.PERSON], 200, 300, [(.9, (60, 30, 80, 200))]), [])

    def test_several_people_get_disjoint_areas(self):
        faces = [(.9, (60, 40, 40, 40)), (.8, (260, 40, 40, 40)), (.7, (70, 60, 40, 40))]
        persons = [(.6, (20, 30, 120, 260)), (.6, (220, 30, 120, 260))]
        self.assertEqual(len(breathe_regions(faces, persons, 400, 300)), 2)

    def test_neighbors_side_by_side_both_breathe(self):
        faces = [(.9, (60, 40, 40, 40)), (.8, (130, 40, 40, 40))]
        persons = [(.6, (10, 30, 120, 200)), (.6, (100, 30, 120, 200))]
        regions = breathe_regions(faces, persons, 300, 300)
        self.assertEqual(len(regions), 2)
        a, b = sorted(regions)
        self.assertLessEqual(a[0] + a[2], b[0])


if __name__ == "__main__":
    unittest.main()
