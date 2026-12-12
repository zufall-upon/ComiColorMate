from pathlib import Path
import sys
import unittest

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from puppets import CELL, characters, expression, loose_figures, first_row, outside_bubbles, protection, reading_order, rig, scene_line, scene_panels


class Puppets(unittest.TestCase):
    W, H = 300, 400

    def test_packed_growth_matches_four_neighbours_with_boundaries_and_limits(self):
        from puppets import _grow
        rng = np.random.default_rng(381)
        for w in (1, 7, 8, 9, 15, 16, 17, 96, 129):
            allowed = (rng.random((20, w)) > .28)[::2, ::-1]
            seed = np.zeros_like(allowed)
            seed[0, -1] = True
            allowed[0, -1] = True
            allowed[1, 0] = True
            for limit in (0, 1, 7, w + 19):
                expected = seed & allowed
                for _ in range(limit):
                    step = expected.copy()
                    step[1:] |= expected[:-1]
                    step[:-1] |= expected[1:]
                    step[:, 1:] |= expected[:, :-1]
                    step[:, :-1] |= expected[:, 1:]
                    expected = step & allowed
                np.testing.assert_array_equal(_grow(seed, allowed, limit), expected)

    def test_secondary_region_cannot_replace_the_normal_pairing(self):
        from puppets import secondary_region
        small = (24, 70, 155, 170)
        big = (2, 8, 295, 380)
        bodies = [(.43, big), (.48, small)]
        chars = characters([(.95, (55, 90, 105, 130))], bodies, self.W, self.H)
        self.assertEqual([c["body"] for c in chars], [small])
        self.assertEqual(secondary_region(bodies, chars, self.W, self.H), big)
        self.assertIsNone(secondary_region(bodies, [], self.W, self.H))
        self.assertIsNone(secondary_region([(.34, big)], chars, self.W, self.H))
        self.assertIsNone(secondary_region([(.46, (-400, 0, 20, 400))], chars, self.W, self.H))
        self.assertIsNone(secondary_region(bodies, [{"body": (0, 0, 290, 370)}], self.W, self.H))
        self.assertIsNone(secondary_region(bodies, chars + [{"body": big, "lower": True}], self.W, self.H))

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


class AttachedAxis(unittest.TestCase):
    W, H = 400, 480
    box = (0, 0, W, H)
    joint = np.array([200, 320])

    def fixture(self, angle):
        u, v = np.cos(np.radians(angle)), np.sin(np.radians(angle))
        y, x = np.ogrid[:self.H, :self.W]
        x, y = x - self.joint[0], y - self.joint[1]
        t, d = x * u + y * v, abs(x * v - y * u)
        base = (t >= -78) & (t <= 0) & (d <= 58)
        rod = (t >= 0) & (t <= 100) & (d <= 16)
        return base, rod, t, d, np.array([u, v])

    @staticmethod
    def image(mask, fg=205, bg=255):
        return Image.fromarray(np.where(mask, fg, bg).astype(np.uint8)).convert("RGB")

    def test_axis_points_out_of_base_and_entire_assembly_uses_one_weight(self):
        from puppets import lower_shaft, lower_body_rig
        for degree in range(0, 360, 15):
            with self.subTest(degree=degree):
                base, rod, _, _, axis = self.fixture(degree)
                shape = (base | rod).astype(np.float32)
                found = lower_shaft(self.image(shape), self.box, shape, with_support=True)
                self.assertIsNotNone(found)
                prop, support = found
                np.testing.assert_allclose(prop[:2], self.joint, atol=5)
                np.testing.assert_allclose(prop[2:4], self.joint + 100 * axis, atol=5)
                rig = lower_body_rig(self.box, self.W, self.H, shape, np.zeros_like(shape), prop, support)
                (x, y, w, h), moving, fixed, pivot, _ = rig
                self.assertEqual(pivot, (prop[0] - x, prop[1] - y))
                self.assertFalse(fixed.any())
                for t in (-40, 0, 50, 80):
                    col, row = np.rint(self.joint + t * axis).astype(int) - [x, y]
                    self.assertTrue(0 <= col < w and 0 <= row < h)
                    self.assertEqual(moving[row // CELL, col // CELL], 255)
                self.assertIn(" | P ice_bar ", scene_line([("ice_bar", *rig, prop)], []))

    def test_greyscale_outline_and_dark_ground(self):
        from puppets import _dilate, lower_shaft
        for angle in (0, 40, 135, 270):
            base, rod, _, _, axis = self.fixture(angle)
            mask = base | rod
            for image in (self.image(mask), self.image(mask & _dilate(~mask, 3), 0),
                          self.image(mask, 220, 5)):
                prop = lower_shaft(image, self.box)
                self.assertIsNotNone(prop)
                np.testing.assert_allclose(prop[2:4], self.joint + 100 * axis, atol=6)

    def test_additional_grids_only_after_a_miss_and_at_most_twice(self):
        import puppets
        from unittest.mock import patch
        mask = np.ones((self.H, self.W), np.float32)
        image = self.image(mask)
        for success in (1, 2, 3, None):
            answers = [iter([i] if i == success else []) for i in (1, 2, 3)]
            with patch.object(puppets, "_assemblies", side_effect=answers) as scan:
                result = puppets.lower_shaft(image, self.box, mask, retry=True)
                self.assertEqual(result, success)
                self.assertEqual(scan.call_count, success or 3)
                self.assertEqual(len({call.args[3] for call in scan.call_args_list}), scan.call_count)
        for extent, count in [(90, 1), (768, 3), (769, 2), (1900, 2)]:
            box = (0, 0, 60, extent)
            with patch.object(puppets, "_assemblies", return_value=iter(())) as scan:
                self.assertIsNone(puppets.lower_shaft(image, box, mask, retry=True))
                self.assertEqual(scan.call_count, count)
                if extent > 768:
                    self.assertEqual(scan.call_args.args[3], 240)
                    self.assertTrue(scan.call_args.kwargs["bounded"])

    def test_large_view_one_bounded_retry_finds_a_thin_diagonal(self):
        from puppets import lower_shaft
        w, h = 1000, 1200
        y, x = np.ogrid[:h, :w]
        x, y = x - w / 2, y - h / 2
        u, v = np.cos(np.radians(35)), np.sin(np.radians(35))
        t, d = x*u + y*v, abs(x*v - y*u)
        base = (t >= -190) & (t <= 0) & (d < 155)
        rod = (t >= 0) & (t <= 135) & (d < 9)
        for connected in [True, False]:
            m = (base | (rod & (t >= (0 if connected else 50)))).astype(np.float32)
            image, box = self.image(m, 80), (0, 0, w, h)
            self.assertIsNone(lower_shaft(image, box, m))
            found = lower_shaft(image, box, m, retry=True)
            self.assertEqual(found is not None, connected)
            if connected:
                np.testing.assert_allclose(found[2:4], (w / 2 + u * 135, h / 2 + v * 135), atol=8)

    def test_independent_object_and_expression_share_a_panel_and_one_detection_box(self):
        from puppets import separate_panel_axis, axis_area_clear, graphic_assemblies
        face = (.95, (160, 30, 213, 85))
        chars = characters([face], [(.97, self.box)], self.W, self.H)
        self.assertEqual(len(chars), 1)
        self.assertTrue(chars[0]["seen"])
        person = np.zeros((self.H, self.W), np.float32)
        person[30:85, 160:213] = 1
        protect = np.zeros_like(person)
        original = ("happy", *rig(chars[0], self.W, self.H, person, protect), None)
        for angle in range(0, 360, 45):
            base, rod, _, _, axis = self.fixture(angle)
            image = self.image(base | rod | (person > 0), 80)
            obj = separate_panel_axis(image, chars, person)
            self.assertIsNotNone(obj, angle)
            np.testing.assert_allclose(obj[-1][2:4], self.joint + 100 * axis, atol=5)
            # A three-quarter view clips the face out of the panel. The
            # independent graphic must keep its direction in either view.
            top = self.H // 4
            cropped = graphic_assemblies(image.crop((0, top, self.W, self.H)))
            self.assertEqual(len(cropped), 1)
            points = np.array(cropped[0][0][:4]) + [0, top, 0, top]
            np.testing.assert_allclose(points, obj[-1][:4], atol=5)
            self.assertTrue(axis_area_clear(obj, [original], protect))
            spec = scene_line([original, obj], [])
            self.assertEqual(spec.count("| P happy "), 1)
            self.assertEqual(spec.count("| P ice_bar "), 1)
            self.assertTrue(obj[2].any())
            self.assertFalse(obj[3].any())
            lettering = protect.copy()
            lettering[320, 200] = 1
            self.assertFalse(axis_area_clear(obj, [original], lettering))
            self.assertFalse(axis_area_clear(obj, [obj], protect))
            self.assertIsNone(separate_panel_axis(image, chars, np.maximum(person, base)))

    def test_independent_object_does_not_use_a_piece_of_a_character(self):
        from puppets import separate_panel_axis
        base, rod, *_ = self.fixture(0)
        blank = np.zeros_like(base, dtype=np.float32)
        chars = characters([(.95, (160, 30, 220, 85))], [(.97, self.box)], self.W, self.H)
        connected = base | rod
        connected[55:325, 129:157] = True
        connected[30:85, 129:215] = True
        for rejected in (connected, base, rod):
            self.assertIsNone(separate_panel_axis(self.image(rejected, 80), chars, blank))
        inside = characters([(.95, (185, 300, 230, 360))], [(.97, self.box)], self.W, self.H)
        self.assertIsNone(separate_panel_axis(self.image(base | rod, 80), inside, blank))

    def test_virtual_crop_recovers_isolated_object_in_original_panel_coordinates(self):
        from puppets import separate_panel_axis, axis_area_clear
        # Flat background bands: only the lower view has a dominant surface.
        rgb = np.empty((self.H, self.W, 3), np.uint8)
        rgb[:120], rgb[120:220], rgb[220:310], rgb[310:] = 104, 106, 108, 110
        rgb[30:85, 160:213] = 56
        rgb[294:365, 144:256] = 60
        rgb[365:458, 186:214] = (235, 180, 40)
        image = Image.fromarray(rgb)
        bodies = [(.97, self.box)]
        chars = characters([(.95, (160, 30, 213, 85))], bodies, self.W, self.H)
        person = np.zeros((self.H, self.W), np.float32)
        person[30:85, 160:213] = 1
        self.assertIsNone(separate_panel_axis(image, chars, person))
        obj = separate_panel_axis(image, chars, person, retry_bodies=bodies)
        self.assertIsNotNone(obj)
        np.testing.assert_allclose(obj[-1][:4], (200, 365, 200, 458), atol=3)
        x, y, w, h = obj[1]
        rows, cols = obj[2].shape
        for px, py, expected in [(155, 320, 255), (200, 400, 255), (152, 400, 0)]:
            self.assertEqual(obj[2][(py-y)*rows//h, (px-x)*cols//w], expected)
        guard = np.zeros_like(person)
        self.assertTrue(axis_area_clear(obj, [], guard))
        guard[313, 190] = 1
        self.assertFalse(axis_area_clear(obj, [], guard))
        self.assertIsNone(separate_panel_axis(image, chars, person + guard, retry_bodies=bodies))
        self.assertIsNone(separate_panel_axis(image, chars, np.ones_like(person), retry_bodies=bodies))
        rgb[294:365, 144:256] = 110  # A colour stripe alone has no base.
        self.assertIsNone(separate_panel_axis(Image.fromarray(rgb), chars, person, retry_bodies=bodies))

    def test_virtual_crop_is_bounded_and_requires_an_actual_paired_detection(self):
        import puppets
        from unittest.mock import patch
        image = Image.new("RGB", (self.W, self.H), "white")
        mask = np.zeros((self.H, self.W), np.float32)
        bodies = [(.97, self.box)]
        faces = [(.95, (160, 30, 213, 85)), (.78, (100, 110, 140, 160))]
        chars = characters(faces, bodies, self.W, self.H)
        with patch.object(puppets, "_cropped_object", return_value=None) as retry:
            for boxes in ([], [(.49, self.box)], [(.93, (0, 0, 390, 480))]):
                puppets.separate_panel_axis(image, chars, mask, retry_bodies=boxes)
            puppets.separate_panel_axis(image, chars + [{"lower": True}], mask, retry_bodies=bodies)
            retry.assert_not_called()
            puppets.separate_panel_axis(image, chars, mask, retry_bodies=bodies * 2)
            retry.assert_called_once()
            self.assertEqual(retry.call_args.args[-1], self.H // 4)

    def test_object_grid_is_bounded_even_on_a_large_panel(self):
        from puppets import separate_panel_axis
        base, rod, *_ = self.fixture(0)
        size = (2000, 2400)
        image = self.image(base | rod, 80).resize(size)
        chars = characters([(.95, (550, 80, 760, 330))], [], *size)
        obj = separate_panel_axis(image, chars, np.zeros(size[::-1], np.float32))
        self.assertIsNotNone(obj)
        self.assertGreater(obj[1][2], 768)
        self.assertLessEqual(max(obj[2].shape), 240)

    def test_thin_diagonal_rod_retains_its_direction_with_a_finer_grid(self):
        from puppets import lower_shaft
        w, h = 293, 353
        angle = np.radians(60)
        u, v = np.cos(angle), np.sin(angle)
        y, x = np.ogrid[:h, :w]
        x = x - (w * .5 + 1.7 * np.sin(4))
        y = y - (h * .5 + 2.4 * np.cos(4))
        t, d = x * u + y * v, abs(x * v - y * u)
        base = (t >= -.19*w) & (t <= 0) & (d < .155*w)
        rod = (t >= 0) & (t <= 15*.0095*w) & (d < .0095*w)
        shape = base | rod
        prop = lower_shaft(self.image(shape, 80), (0, 0, w, h), shape.astype(np.float32), retry=True)
        self.assertIsNotNone(prop)
        dx, dy = prop[2] - prop[0], prop[3] - prop[1]
        self.assertGreater((dx*u + dy*v) / np.hypot(dx, dy), .985)
        gap = base | (rod & (t > .055*w))
        self.assertIsNone(lower_shaft(self.image(gap, 80), (0, 0, w, h), gap.astype(np.float32), retry=True))

    def test_clipped_panel_checks_width_once_without_relaxing_gap_or_support(self):
        import puppets
        from unittest.mock import patch
        # A painted handle with a dark transverse band, cropped from above.
        w, h = 800, 1131
        image = np.full((h, w, 3), 255, np.uint8)
        image[680:860, 220:580] = (90, 90, 190)
        image[860:, 365:435] = (235, 180, 40)
        image[1050:1076, 365:435] = (20, 20, 20)
        mask = (image[:, :, 0] != 255).astype(np.float32)
        cut = h // 4
        with patch.object(puppets, "_strip_sample", wraps=puppets._strip_sample) as sample:
            full = puppets.colour_strip_axis(Image.fromarray(image), (0, 0, w, h), mask)
            self.assertIsNotNone(full)
            self.assertEqual(sample.call_count, 1)
            view, box = Image.fromarray(image[cut:]), (0, 0, w, h - cut)
            sample.reset_mock()
            partial = puppets.colour_strip_axis(view, box, mask[cut:])
            self.assertEqual(sample.call_count, 2)
            np.testing.assert_allclose(np.array(partial) + [0, cut, 0, cut, 0], full, atol=2)
            sample.reset_mock()
            self.assertIsNone(puppets.colour_strip_axis(view, box, np.zeros_like(mask[cut:])))
            self.assertEqual(sample.call_count, 2)
            sample.reset_mock()
            puppets.colour_strip_axis(view, (0, 90, w, h-cut), mask[cut:])
            self.assertEqual(sample.call_count, 1)
        image[1050:1100, 365:435] = (20, 20, 20)
        self.assertIsNone(puppets.colour_strip_axis(Image.fromarray(image[cut:]), box, mask[cut:]))

    def test_colour_strip_reaching_edge_stays_in_panel(self):
        from puppets import colour_strip_axis, lower_body_rig
        # An unoutlined orange handle extending below a blue block.
        im = np.full((self.H, self.W, 3), 255, np.uint8)
        im[210:365, 100:300] = (70, 100, 185)
        im[365:, 181:219] = (230, 155, 65)
        shape = (im[:, :, 0] < 255).astype(np.float32)
        prop = colour_strip_axis(Image.fromarray(im), self.box, shape)
        self.assertIsNotNone(prop)
        self.assertEqual(prop[0], prop[2])
        self.assertGreater(prop[3], prop[1])
        self.assertLess(prop[3], self.H)
        (x, y, w, h), moving, _, _, _ = lower_body_rig(
            self.box, self.W, self.H, shape, np.zeros_like(shape), prop)
        self.assertLessEqual(y + h, self.H)
        self.assertLessEqual(x + w, self.W)
        for row in (340, 405):
            self.assertGreater(moving[(row-y)//CELL, (200-x)//CELL], 220)
        self.assertIsNone(lower_body_rig(self.box, self.W, self.H, shape, np.ones_like(shape), prop))

    def test_colour_strip_rejects_ambiguous_or_detached_candidates(self):
        from puppets import colour_strip_axis
        shape = np.ones((self.H, self.W), np.float32)
        for colour in ((210, 145, 65), (200, 200, 200), (10, 10, 10)):
            self.assertIsNone(colour_strip_axis(Image.new("RGB", (self.W, self.H), colour), self.box, shape))
        im = np.full((self.H, self.W, 3), 255, np.uint8)
        im[365:, 181:219] = (230, 155, 65)
        self.assertIsNone(colour_strip_axis(Image.fromarray(im), self.box, np.zeros_like(shape)))
        shape[:365] = 0.
        self.assertIsNone(colour_strip_axis(Image.fromarray(im), self.box, shape))
        self.assertIsNone(colour_strip_axis(Image.fromarray(im), (0, 0, 8, 8), shape))

    def test_full_page_without_person_boxes_finds_all_four_axes_once(self):
        from puppets import graphic_assemblies
        directions = (270, 0, 40, 135)
        drawings = []
        for angle in directions:
            base, rod, *_ = self.fixture(angle)
            drawings.append((base | rod)[160:460, 40:360])
        page = self.image(np.hstack(drawings))
        detected = sorted(prop for prop, _ in graphic_assemblies(page))
        self.assertEqual(len(detected), len(directions))
        for (x, y, tx, ty, _), angle in zip(detected, directions):
            unit = np.array([tx - x, ty - y]) / np.hypot(tx - x, ty - y)
            np.testing.assert_allclose(unit, [np.cos(np.radians(angle)), np.sin(np.radians(angle))], atol=.07)
        self.assertEqual(graphic_assemblies(self.image(base)), [])
        self.assertEqual(graphic_assemblies(self.image(rod)), [])

    def test_rejects_unconnected_and_ambiguous_shapes(self):
        from puppets import lower_shaft
        for angle in (0, 45, 90, 145, 270):
            base, rod, t, d, _ = self.fixture(angle)
            for mask in (base, rod, base | (rod & (t >= 14)),
                         base | rod | ((t >= 90) & (t <= 115) & (d < 46))):
                self.assertIsNone(lower_shaft(self.image(mask), self.box), angle)
            self.assertIsNone(lower_shaft(self.image(base | rod), self.box, np.zeros_like(base)))

    def test_joined_supports_keep_direction_and_move_by_different_amounts(self):
        from puppets import _contact_point, _joined_assembly, _joined_body_rig
        for angle in range(0, 360, 45):
            with self.subTest(angle=angle):
                axis = np.array([np.cos(np.radians(angle)), np.sin(np.radians(angle))])
                center = np.array([self.W, self.H]) // 2
                y, x = np.ogrid[:self.H, :self.W]
                x, y = x - center[0], y - center[1]
                along = abs(x * axis[0] + y * axis[1])
                across = abs(y * axis[0] - x * axis[1])
                blocks = (along >= 32) & (along <= 165) & (across < 76)
                bridge = (along < 32) & (across <= 10)
                shape = (blocks | bridge).astype(np.float32)
                image = self.image(shape)
                face = center + 137 * axis
                faces = [(.9, (*(face - 18), *(face + 18)))]
                contact = _contact_point(image, faces, [(.9, self.box)])
                self.assertIsNotNone(contact)
                prop, support = _joined_assembly(image, faces, [(.9, self.box)], shape)
                np.testing.assert_allclose(prop[:2], center - 32 * axis, atol=5)
                np.testing.assert_allclose(prop[2:4], center + 32 * axis, atol=5)
                rect, weights, _, pivot, _ = _joined_body_rig(
                    self.box, self.W, self.H, shape, np.zeros_like(shape), prop, support)
                self.assertEqual(pivot, (prop[0] - rect[0], prop[1] - rect[1]))

                def weight(offset):
                    col, row = np.rint(center + offset * axis).astype(int) - rect[:2]
                    if not (0 <= col < rect[2] and 0 <= row < rect[3]):
                        return 0
                    return weights[row // CELL, col // CELL]

                self.assertEqual(weight(-60), weight(0))
                self.assertGreater(weight(60), 0)
                self.assertLess(weight(60), weight(-60))
                self.assertEqual(weight(137), 0)
                self.assertIsNone(_joined_body_rig(
                    self.box, self.W, self.H, shape, np.ones_like(shape), prop, support))
                for invalid in (blocks, np.ones_like(blocks)):
                    self.assertIsNone(_joined_assembly(image, faces, [(.9, self.box)], invalid))
                self.assertIsNone(_contact_point(self.image(blocks), faces, [(.9, self.box)]))

    def test_protection_and_disconnected_island(self):
        from puppets import lower_body_rig, lower_shaft
        base, rod, t, d, _ = self.fixture(0)
        shape = (base | rod | ((t < -90) & (t > -110) & (d < 20))).astype(np.float32)
        prop, support = lower_shaft(self.image(shape), self.box, shape, with_support=True)
        self.assertIsNone(lower_body_rig(self.box, self.W, self.H, shape, np.ones_like(shape), prop, support))
        (x, y, w, h), moving, *_ = lower_body_rig(
            self.box, self.W, self.H, shape, np.zeros_like(shape), prop, support)
        if x <= 100 < x + w:
            self.assertEqual(moving[(320 - y) // CELL, (100 - x) // CELL], 0)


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
    def test_duplicate_panels_do_not_discard_each_other(self):
        panel = (11, 8, 511, 508)
        for drift in (0, 1, 2, 9):
            duplicate = (11 + drift, 8, 511 + drift, 508)
            for items in ([panel, duplicate], [duplicate, panel]):
                self.assertEqual(reading_order(items, 540, 560), [panel])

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
