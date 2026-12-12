from pathlib import Path
from io import BytesIO
import pickle
import struct
import sys
import threading
import unittest
from unittest.mock import Mock, patch

import numpy as np
from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import layout_worker
from worker import face_action, with_expression, LayoutChild, LAYOUT_IDLE_SECONDS, PageLetters


class ShaftOption(unittest.TestCase):
    def test_contour_search_changes_on_next_page_without_restarting_detector(self):
        import worker
        import puppets
        from types import SimpleNamespace
        from tempfile import TemporaryDirectory
        with TemporaryDirectory() as tmp:
            home = Path(tmp)
            (home / "rtdetr").mkdir()
            (home / "rtdetr/model.onnx").touch()
            detector = Mock()
            detector.detect.return_value = {"frame": [], "body": [], "face": [], "text": []}
            inference = Mock()
            inference.PeopleDetector.return_value = detector
            dxgi = Mock()
            dxgi.find_adapter.return_value = (0, "test")
            replies = []
            wire = BytesIO(b"".join(mode + b" 32 32\n" + bytes(32 * 32 * 3)
                                    for mode in (b"PAGE", b"PAGE_SHAFT", b"PAGE")))
            with (patch.dict(sys.modules, {"inference": inference, "dxgi": dxgi}),
                  patch.object(sys, "argv", ["worker.py", "--luid", "0"]),
                  patch.object(sys, "stdin", SimpleNamespace(buffer=wire)),
                  patch.object(worker, "HOME", home),
                  patch.object(worker, "HEAD_BOB_AGGRESSIVE", False),
                  patch.object(worker, "configure_dlls"),
                  patch.object(worker, "log"),
                  patch.object(worker, "respond", replies.append),
                  patch.object(puppets, "graphic_assemblies", return_value=[]) as search):
                worker.main()
            self.assertEqual(replies, ["READY", "PAGE", "PAGE", "PAGE"])
            inference.PeopleDetector.assert_called_once()
            self.assertEqual(detector.detect.call_count, 3)
            search.assert_called_once()

    def test_page_mode_switch_keeps_wire_alignment(self):
        from worker import read_panel
        stream = BytesIO(b"PAGE 1 1\nabcPAGE_SHAFT 1 1\r\ndefFACES 0 0 1 1\nPAGE 1 1\nghi")
        self.assertEqual(read_panel(stream), ("PAGE", 1, 1, b"abc"))
        self.assertEqual(read_panel(stream), ("PAGE_SHAFT", 1, 1, b"def"))
        self.assertEqual(read_panel(stream), ("FACES", 0, 0, 1, 1))
        self.assertEqual(read_panel(stream), ("PAGE", 1, 1, b"ghi"))
        self.assertIsNone(read_panel(stream))
        with self.assertRaises(ValueError):
            read_panel(BytesIO(b"PAGE_SHAFT 0 5\n"))


class HipOption(unittest.TestCase):
    def test_switch_is_independent_and_lettering_still_blocks_the_join(self):
        import worker
        import puppets
        from types import SimpleNamespace
        from tempfile import TemporaryDirectory

        w, h = 420, 360
        y, x = np.ogrid[:h, :w]
        across, along = abs(y - 180), abs(x - 210)
        shape = (((along >= 32) & (along <= 165) & (across <= 76))
                 | ((along < 32) & (across <= 10)))
        image = Image.fromarray(np.where(shape, 152, 255).astype(np.uint8)).convert("RGB")
        page = Image.new("RGB", (570, 495), "white")
        px, py = 79, 63
        page.paste(image, (px, py))
        panel = f"{px} {py} {w} {h}"
        with TemporaryDirectory() as tmp:
            home = Path(tmp)
            for name in ("rtdetr/model.onnx", "animeseg/isnetis.onnx"):
                path = home / name
                path.parent.mkdir(exist_ok=True)
                path.touch()
            for head in (False, True):
                for hip in (False, True):
                    for protected in (False, True):
                        with self.subTest(head=head, hip=hip, protected=protected):
                            inference = Mock()
                            inference.PeopleDetector.return_value.detect.return_value = {
                                "frame": [(.9, (px, py, px + w, py + h))],
                                "body": [(.9, (px, py, px + w, py + h))],
                                "face": [(.9, (px + 329, py + 162, px + 365, py + 198))],
                                "text": [(.9, (px + 195, py + 165, px + 225, py + 195))] if protected else [],
                            }
                            inference.Segmenter.return_value.segment.return_value = shape.astype(np.float32)
                            dxgi = Mock()
                            dxgi.find_adapter.return_value = (0, "test")
                            replies = []
                            argv = ["worker.py", "--luid", "0"]
                            if head:
                                argv.append("--head-bob-aggressive")
                            if hip:
                                argv.append("--hip-bob-aggressive")
                            requests = []
                            for mode in ("PAGE", "PAGE_SHAFT", "PAGE"):
                                requests.append(f"{mode} 570 495\n".encode() + page.tobytes()
                                                + f"FACES {panel}\nFINAL {panel}\n".encode())
                            wire = BytesIO(b"".join(requests))
                            with (patch.dict(sys.modules, {"inference": inference, "dxgi": dxgi}),
                                  patch.object(sys, "argv", argv),
                                  patch.object(sys, "stdin", SimpleNamespace(buffer=wire)),
                                  patch.object(worker, "HOME", home),
                                  patch.object(worker, "HEAD_BOB_AGGRESSIVE", False),
                                  patch.object(worker, "configure_dlls"),
                                  patch.object(worker, "log"),
                                  patch.object(worker, "respond", replies.append),
                                  patch.object(puppets, "_joined_assembly", wraps=puppets._joined_assembly) as search):
                                worker.main()
                            self.assertEqual(search.call_count, 3 if hip else 0)
                            inference.PeopleDetector.assert_called_once()
                            self.assertEqual(replies[0], "READY")
                            for start in (1, 4, 7):
                                self.assertEqual(replies[start], "PAGE " + panel)
                                kinds = [part.strip().split()[1] for part in replies[start + 1].split("|")[1:]]
                                self.assertEqual(kinds, ["calm", "ice_bar"] if hip and not protected else ["calm"])
                                self.assertEqual(replies[start + 2], "NONE")


class MouthPropAction(unittest.TestCase):
    face = (40, 25, 110, 125)

    @patch("puppets.mouth_stick")
    def test_food_near_a_face_keeps_its_expression(self, locate):
        kind, prop = face_action(None, self.face, {"popsicle": .9, "smile": .8})
        self.assertEqual((kind, prop), ("happy", None))
        locate.assert_not_called()

    @patch("puppets.mouth_stick")
    def test_requires_visible_geometry_and_serializes_rig_local_coordinates(self, locate):
        from puppets import scene_line
        tags = {"popsicle": .78, "food_in_mouth": .59, "smile": .8}
        locate.return_value = None
        self.assertEqual(face_action(None, self.face, tags), ("happy", None))
        locate.assert_called_once_with(None, self.face, allow_wide=True, ice_bar=True)
        geometry = (70, 100, 130, 145, 12)
        locate.return_value = geometry
        kind, prop = face_action(None, self.face, tags)
        self.assertEqual((kind, prop), ("ice_bar", geometry))
        weights = np.full((2, 2), 255, np.uint8)
        line = scene_line([(kind, (30, 50, 120, 120), weights, weights, (30, 45), 100, prop)], [])
        self.assertIn("| P ice_bar ", line)
        self.assertTrue(line.endswith(" 40 50 100 95 12"), line)

    @patch("puppets.mouth_stick")
    def test_stronger_head_travel_requires_both_ice_bar_and_thickness(self, locate):
        for tags, radius, kind in [
            ({"drinking_straw_in_mouth": .85}, 3, "sip"),
            ({"popsicle_in_mouth": .85}, 3, "sip"),
            ({"chocolate_bar": .8, "food_in_mouth": .6}, 13, "sip"),
            ({"popsicle_in_mouth": .85}, 13, "ice_bar"),
        ]:
            with self.subTest(tags=tags, radius=radius):
                geometry = (70, 100, 130, 145, radius)
                locate.return_value = geometry
                self.assertEqual(face_action(None, self.face, tags), (kind, geometry))

    @patch("puppets.mouth_stick")
    def test_ambiguous_food_checks_only_the_bar_and_beats_expression_if_confirmed(self, locate):
        image = Image.new("RGB", (180, 180))
        geometry = (70, 100, 130, 145, 12)
        locate.return_value = geometry
        tags = {"popsicle": .11, "food_in_mouth": .83, "eating": .41, "smile": .98}
        detail = Mock(return_value=.64)
        self.assertEqual(face_action(image, self.face, tags, detail), ("ice_bar", geometry))
        self.assertEqual(detail.call_count, 1)
        self.assertLess(detail.call_args.args[0].width, image.width)
        # Not an ice bar, but something is held: the head moves along the shaft.
        detail.return_value = .02
        self.assertEqual(face_action(image, self.face, tags, detail), ("slide_bar", geometry))
        detail.reset_mock()
        # No outline and no edges to give a direction: the expression stays.
        locate.return_value = None
        self.assertEqual(face_action(image, self.face, tags, detail), ("happy", None))
        detail.assert_not_called()
        # Eating without anything at the mouth keeps the expression.
        self.assertEqual(face_action(image, self.face, {**tags, "food_in_mouth": .1}, detail), ("happy", None))

    @patch("puppets.mouth_stick")
    def test_strong_expression_and_generic_food_cannot_override_straw_or_force_a_bar(self, locate):
        detail = Mock(side_effect=AssertionError("unnecessary detail pass"))
        tags = {"food_in_mouth": .83, "eating": .7, "smile": .98}
        locate.return_value = (70, 100, 130, 145, 3)
        self.assertEqual(face_action(None, self.face, tags, detail), ("happy", None))
        tags["drinking_straw_in_mouth"] = .9
        self.assertEqual(face_action(None, self.face, tags, detail), ("sip", locate.return_value))
        locate.assert_called_with(None, self.face, allow_wide=False, ice_bar=False)

    @patch("puppets.mouth_object")
    @patch("puppets.mouth_mass_detail")
    @patch("puppets.clipped_bar")
    def test_clear_shapes_slide_without_tags_and_risky_ones_need_a_hint(self, clipped, mass, outlined):
        image = Image.new("RGB", (160, 150))
        tags = {"smile": .40}
        detail = Mock(side_effect=AssertionError("tags are not needed"))
        geometry = (88, 104, 126, 149, 11)
        clipped.return_value, mass.return_value, outlined.return_value = geometry, (None, None), None
        self.assertEqual(face_action(image, self.face, tags, detail), ("slide_bar", geometry))
        # Monochrome, without a sign at the mouth: a clearer one-tone bar...
        clipped.return_value, mass.return_value = None, ((80, 100, 20, 149, 30), "tone")
        self.assertEqual(face_action(image, self.face, tags, detail), ("slide_bar", (80, 100, 20, 149, 30)))
        mass.assert_called_with(image, self.face, readings=("tone",), strict=True)
        # ...then a mosaic, as loosely as anywhere else; nothing else.
        mass.return_value = (None, None)
        outlined.return_value = geometry
        self.assertEqual(face_action(image, self.face, tags, detail), ("happy", None))
        mass.assert_called_with(image, self.face, readings=("mosaic",))
        outlined.assert_not_called()
        # A weak sign at the mouth, or a colour page, allows every reading.
        hinted = {**tags, "mouth_hold": .12}
        self.assertEqual(face_action(image, self.face, hinted, detail), ("slide_bar", geometry))
        mass.assert_called_with(image, self.face)
        self.assertEqual(face_action(image, self.face, tags, detail, colour=True), ("slide_bar", geometry))
        # Without a sign, a clear expression beats a shape; with one, it does not.
        mass.return_value = ((80, 100, 20, 149, 30), "tone")
        laughing = {"smile": .90}
        self.assertEqual(face_action(image, self.face, laughing, detail), ("happy", None))
        self.assertEqual(face_action(image, self.face, {**laughing, "mouth_hold": .12}, detail)[0], "slide_bar")
        self.assertEqual(face_action(image, self.face, laughing, detail, colour=True)[0], "slide_bar")
        # A blush often comes with a held object and does not count.
        self.assertEqual(face_action(image, self.face, {"blush": .95}, detail)[0], "slide_bar")
        # A region-based bar off the characters' silhouette is the background.
        mass.return_value = ((80, 100, 20, 149, 30), "tone")
        outside = np.zeros((150, 160), np.float32)
        self.assertEqual(face_action(image, self.face, tags, detail, colour=True, silhouette=outside), ("happy", None))
        self.assertEqual(face_action(image, self.face, tags, detail, colour=True, silhouette=outside + 1)[0],
                         "slide_bar")
        # A bar cut by the panel edge is not region-based and stays.
        clipped.return_value = geometry
        self.assertEqual(face_action(image, self.face, tags, detail, colour=True, silhouette=outside)[0], "slide_bar")
        clipped.return_value = None
        # head_bob aggressive, the v30 reading: no silhouette or block-edge check.
        mass.return_value = ((80, 100, 20, 149, 30), "tone")
        self.assertEqual(face_action(image, self.face, tags, detail, colour=True, silhouette=outside,
                                     aggressive=True)[0], "slide_bar")
        mass.assert_called_with(image, self.face, blocks=False)
        # A straw keeps its own motion and is never checked for a sliding bar.
        clipped.reset_mock()
        self.assertEqual(face_action(image, self.face, {**tags, "drinking_straw_in_mouth": .9}, detail)[0], "happy")
        clipped.assert_not_called()


class SlideExpressionTest(unittest.TestCase):
    def test_a_sliding_head_keeps_its_expression(self):
        geometry = (80, 100, 20, 149, 30)
        self.assertEqual(with_expression(("slide_bar", geometry), {"blush": .9}), ("slide_bar+flushed", geometry))
        self.assertEqual(with_expression(("slide_bar", geometry), {}), ("slide_bar", geometry))
        self.assertEqual(with_expression(("ice_bar", geometry), {"blush": .9}), ("ice_bar", geometry))
        self.assertEqual(with_expression(("happy", None), {"smile": .9}), ("happy", None))


class MosaicEdgesTest(unittest.TestCase):
    def test_only_straight_block_edges_count_as_a_mosaic(self):
        from PIL import ImageDraw
        from puppets import _blocky
        prop = (20, 60, 180, 60, 20)
        rng = np.random.default_rng(0)
        tiles = np.kron(rng.integers(60, 200, (12, 20)).astype(np.uint8), np.ones((10, 10), np.uint8))
        self.assertTrue(_blocky(Image.fromarray(tiles).convert("RGB"), prop))
        flat = Image.new("RGB", (200, 120), (180, 170, 200))
        self.assertFalse(_blocky(flat, prop))
        curves = flat.copy()
        draw = ImageDraw.Draw(curves)
        for k in range(6):
            draw.arc((-40 + 30 * k, 10, 80 + 30 * k, 130), 200, 340, fill=(40, 30, 30), width=3)
        self.assertFalse(_blocky(curves, prop))


class ColourPageTest(unittest.TestCase):
    def test_colour_artwork_but_not_tinted_monochrome(self):
        from worker import colourful
        from PIL import ImageDraw
        ink = Image.new("L", (240, 240), 235)
        draw = ImageDraw.Draw(ink)
        for k in range(12):
            draw.line((0, 20 * k, 240, 20 * k + 60), fill=40 + 15 * k, width=6)
        self.assertFalse(colourful(ink.convert("RGB")))
        for tint in ((1., .9, .72), (1., .97, .85), (.9, .95, 1.)):
            tinted = Image.merge("RGB", [ink.point(lambda v, k=k: int(v * k)) for k in tint])
            self.assertFalse(colourful(tinted), tint)
        art = ink.convert("RGB")
        ImageDraw.Draw(art).rectangle((40, 40, 160, 160), fill=(200, 80, 60))
        self.assertTrue(colourful(art))


class MouthMassTest(unittest.TestCase):
    face = (40, 20, 120, 100)

    def test_outlined_object_of_any_fill_reaching_away_from_the_lips(self):
        from PIL import ImageDraw
        from puppets import mouth_object
        image = Image.new("RGB", (240, 240), "white")
        draw = ImageDraw.Draw(image)
        draw.ellipse((40, 20, 120, 100), outline="black", width=2)  # face outline
        # A white stick with a dark outline, in front of the face and inside the
        # panel, from the lips to the right. Its inner end is the lip line.
        draw.polygon([(78, 72), (180, 62), (182, 80), (80, 90)], fill="white", outline="black")
        x, y, tx, ty, radius = mouth_object(image, self.face)
        self.assertTrue(abs(x - 85) < 14 and abs(y - 80) < 12, (x, y))
        self.assertGreater(tx, 160)
        self.assertTrue(3 <= radius <= 16, radius)
        # A tilted face: the stick starts away from the estimated mouth.
        tilted = Image.new("RGB", (240, 240), "white")
        draw = ImageDraw.Draw(tilted)
        draw.ellipse((40, 20, 120, 100), outline="black", width=2)
        draw.polygon([(55, 86), (150, 140), (142, 154), (52, 100)], fill="white", outline="black")
        x, y, tx, ty, radius = mouth_object(tilted, self.face)
        self.assertTrue(abs(x - 56) < 12 and abs(y - 93) < 12, (x, y))
        self.assertTrue(tx > 130 and ty > 135, (tx, ty))
        # Nothing at the mouth.
        empty = Image.new("RGB", (240, 240), "white")
        ImageDraw.Draw(empty).ellipse((40, 20, 120, 100), outline="black", width=2)
        self.assertIsNone(mouth_object(empty, self.face))

    def test_direction_follows_the_two_sides_of_an_open_stick(self):
        import math
        from PIL import ImageDraw
        from puppets import mouth_direction
        for degrees in (20, 90, 150):
            with self.subTest(degrees=degrees):
                # Drawn at 4x and reduced, like antialiased line art.
                large = Image.new("RGB", (960, 960), "white")
                draw = ImageDraw.Draw(large)
                ux, uy = math.cos(math.radians(degrees)), math.sin(math.radians(degrees))
                # Two parallel sides from the lips, 12 px apart, ends left open.
                for side in (-6, 6):
                    x0, y0 = 80 - side * uy + 6 * ux, 79 + side * ux + 6 * uy
                    draw.line([(4 * v) for v in (x0, y0, x0 + 70 * ux, y0 + 70 * uy)], fill="black", width=8)
                image = large.resize((240, 240), Image.Resampling.LANCZOS)
                x, y, tx, ty, radius = mouth_direction(image, self.face)
                found = math.degrees(math.atan2(ty - y, tx - x)) % 360
                self.assertLess(abs(found - degrees), 6, found)
                self.assertTrue(abs(x - 80) < 6 and abs(y - 79) < 6, (x, y))
                self.assertTrue(4 <= radius <= 9, radius)
        self.assertIsNone(mouth_direction(Image.new("RGB", (240, 240), "white"), self.face))

    def test_solid_mass_from_the_lips_to_the_panel_edge(self):
        from PIL import ImageDraw
        from puppets import mouth_mass
        image = Image.new("RGB", (200, 220), "white")
        draw = ImageDraw.Draw(image)
        draw.line((80, 79, 40, 219), fill="black", width=28)
        x, y, tx, ty, radius = mouth_mass(image, self.face)
        self.assertTrue(abs(x - 78) < 12 and abs(y - 82) < 12, (x, y))
        # The far end is where the bar leaves the 0.75-face-width window,
        # along the drawn direction (down and to the left).
        self.assertTrue(tx < x and ty > 125, (tx, ty))
        self.assertAlmostEqual((tx - x) / (ty - y), -40 / 140, delta=.12)
        self.assertTrue(8 <= radius <= 24, radius)
        # Inside the panel, and in any flat tone (a blur over the object).
        inside = Image.new("RGB", (200, 260), "white")
        ImageDraw.Draw(inside).line((80, 79, 40, 219), fill=(150, 150, 150), width=28)
        x, y, tx, ty, radius = mouth_mass(inside, self.face)
        self.assertTrue(abs(x - 78) < 12 and abs(y - 84) < 14, (x, y))
        self.assertGreater(ty, 130)
        # Hatching across it and a highlight along it do not break it up.
        noisy = Image.new("RGB", (200, 260), "white")
        draw = ImageDraw.Draw(noisy)
        draw.line((80, 79, 40, 219), fill=(150, 150, 150), width=28)
        for k in range(8):
            y0 = 100 + 14 * k
            x0 = 80 - 40 * (y0 - 79) / 140
            draw.line((x0 - 12, y0 - 2, x0 + 12, y0 + 4), fill=(40, 40, 40), width=2)
        draw.line((76, 84, 38, 214), fill=(235, 235, 235), width=2)
        x, y, tx, ty, radius = mouth_mass(noisy, self.face)
        self.assertTrue(abs(x - 78) < 12 and abs(y - 84) < 14, (x, y))
        self.assertGreater(ty, 125)
        self.assertAlmostEqual((tx - x) / (ty - y), -40 / 140, delta=.12)
        # Stripes too thick to smooth away (6 px here): two tones across it.
        striped = Image.new("RGB", (200, 260), "white")
        stripes = Image.new("L", (200, 260), 0)
        ImageDraw.Draw(stripes).line((80, 79, 40, 219), fill=255, width=28)
        pattern = Image.new("RGB", (200, 260))
        pattern.putdata([(60,) * 3 if ((x + y) // 6) % 2 else (210,) * 3 for y in range(260) for x in range(200)])
        striped.paste(pattern, mask=stripes)
        x, y, tx, ty, radius = mouth_mass(striped, self.face)
        self.assertTrue(abs(x - 78) < 14 and abs(y - 84) < 16, (x, y))
        self.assertGreater(ty, 125)
        self.assertAlmostEqual((tx - x) / (ty - y), -40 / 140, delta=.15)
        # A gray bar crossed by four thick marker bands, with dark hair beside it.
        marked = Image.new("RGB", (200, 260), "white")
        draw = ImageDraw.Draw(marked)
        draw.rectangle((0, 40, 38, 259), fill=(25, 25, 25))
        draw.rectangle((122, 40, 199, 259), fill=(25, 25, 25))
        draw.line((80, 79, 40, 219), fill=(160, 160, 160), width=28)
        bands = Image.new("L", (200, 260), 0)
        for k in range(4):
            t = (k + .7) / 4.4
            bx, by = 80 - 40 * t, 79 + 140 * t
            ImageDraw.Draw(bands).line((bx - 29, by - 8, bx + 29, by + 8), fill=255, width=16)
        marked.paste((30, 30, 30), mask=Image.fromarray(np.minimum(np.asarray(stripes), np.asarray(bands))))
        x, y, tx, ty, radius = mouth_mass(marked, self.face)
        self.assertTrue(abs(x - 78) < 14 and abs(y - 84) < 16, (x, y))
        self.assertAlmostEqual((tx - x) / (ty - y), -40 / 140, delta=.15)
        # A mosaic: random tones in 6 and 8 px blocks. The seed gives tiles whose
        # tones neither one nor two tone classes cover.
        for block in (6, 8):
            with self.subTest(block=block):
                rng = np.random.default_rng(2)
                tiles = rng.integers(90, 211, (260 // block + 1, 200 // block + 1)).astype(np.uint8)
                tiles = np.kron(tiles, np.ones((block, block), np.uint8))[:260, :200]
                mosaic = Image.new("RGB", (200, 260), "white")
                mosaic.paste(Image.fromarray(tiles).convert("RGB"), mask=stripes)
                x, y, tx, ty, radius = mouth_mass(mosaic, self.face)
                self.assertTrue(abs(x - 78) < 14 and abs(y - 84) < 16, (x, y))
                self.assertAlmostEqual((tx - x) / (ty - y), -40 / 140, delta=.15)
        # A striped shirt filling the lower panel is not a bar.
        shirt = Image.new("RGB", (200, 260), "white")
        wide = Image.new("L", (200, 260), 0)
        ImageDraw.Draw(wide).rectangle((0, 90, 199, 259), fill=255)
        shirt.paste(pattern, mask=wide)
        self.assertIsNone(mouth_mass(shirt, self.face))
        # Not when it is the same tone as the skin, or not along one axis.
        skin = Image.new("RGB", (200, 260), (150, 150, 150))
        ImageDraw.Draw(skin).line((80, 79, 40, 219), fill=(150, 150, 150), width=28)
        self.assertIsNone(mouth_mass(skin, self.face))
        blob = Image.new("RGB", (200, 220), "white")
        ImageDraw.Draw(blob).rectangle((0, 70, 199, 219), fill="black")
        self.assertIsNone(mouth_mass(blob, self.face))


class PeopleInputTest(unittest.TestCase):
    def test_color_illustration_is_one_monochrome_pass_without_changing_the_source(self):
        from inference import PeopleDetector
        detector = object.__new__(PeopleDetector)
        detector.SIZE = 16
        detector.session = Mock()
        detector.session.run.return_value = [[[]], [[]], [[]]]
        page = Image.new("RGB", (160, 64), (190, 50, 20))
        page.paste((30, 120, 200), (0, 32, 160, 64))
        original = page.tobytes()
        detector.detect(page, lambda: None)
        detector.session.run.assert_called_once()
        pixels = detector.session.run.call_args.args[1]["images"][0]
        np.testing.assert_array_equal(pixels[0], pixels[1])
        np.testing.assert_array_equal(pixels[1], pixels[2])
        self.assertGreater(np.ptp(pixels), 0)
        self.assertEqual(page.tobytes(), original)

        page.paste("white", (77, 0, 83, 64))
        detector.session.reset_mock()
        detector.detect(page, lambda: None)
        self.assertEqual(detector.session.run.call_count, 2)
        self.assertTrue(PeopleDetector._looks_like_spread(page.convert("L").convert("RGB")))


class PageLettersTest(unittest.TestCase):
    def test_only_the_requested_page_runs_the_detector(self):
        found = {0: [], 1: [], 2: []}
        detect = Mock(return_value=found)
        letters = PageLetters(detect)
        letters.submit(1, "previous page")
        letters.submit(2, "visible page")
        with self.assertRaises(InterruptedError):
            letters.wait(2, Mock(side_effect=InterruptedError))
        detect.assert_not_called()
        self.assertIsNone(letters.ready(2))
        check = lambda: None
        self.assertEqual(letters.wait(2, check), found)
        letters.wait(2, check)
        detect.assert_called_once_with("visible page", check)
        letters.submit(3, "next page")
        letters.wait(3, check)
        self.assertEqual(detect.call_count, 2)
        self.assertIsNone(letters.ready(2))

    def test_a_cancelled_detection_is_retried_for_the_same_page(self):
        found = {0: [], 1: [], 2: []}
        detect = Mock(side_effect=[InterruptedError, found])
        letters = PageLetters(detect)
        letters.submit(4, "page")
        with self.assertRaises(InterruptedError):
            letters.wait(4, lambda: None)
        self.assertEqual(letters.wait(4, lambda: None), found)

    def test_a_failed_child_leaves_the_page_without_lettering(self):
        letters = PageLetters(Mock(side_effect=RuntimeError("lettering process failed")))
        letters.submit(5, "page")
        self.assertEqual(letters.wait(5, lambda: None), {0: [], 1: [], 2: []})


class LayoutChildTest(unittest.TestCase):
    def test_no_model_is_loaded_before_the_first_budgeted_request(self):
        inference = Mock()
        with patch.dict(sys.modules, {"inference": inference}), \
             patch.object(layout_worker, "configure_dlls"), \
             patch.object(sys, "stdin", Mock(buffer=BytesIO())):
            layout_worker.main()
        inference.LayoutDetector.assert_not_called()

    def test_a_cancelled_page_never_starts_a_lettering_process(self):
        layout = LayoutChild(0)
        layout._start = Mock()
        with self.assertRaises(InterruptedError):
            layout.detect(Mock(), Mock(side_effect=InterruptedError))
        layout._start.assert_not_called()

    def prepare_request(self):
        reading, release, cancelled = threading.Event(), threading.Event(), threading.Event()
        payload = pickle.dumps({0: [], 1: [], 2: []})

        class SlowReply(BytesIO):
            def read(self, size):
                reading.set()
                if not release.wait(5):
                    raise TimeoutError()
                return super().read(size)

        layout = LayoutChild(0)
        child = layout.child = Mock()
        child.stdout = SlowReply(struct.pack("<Q", len(payload)) + payload)
        child.poll.return_value = None
        child.kill.side_effect = release.set
        job = layout.job = Mock()
        job.peak.return_value = 0
        image = Mock(width=2, height=2)
        image.tobytes.return_value = bytes(12)

        def check():
            if reading.is_set():
                cancelled.set()
                raise InterruptedError()

        errors = []
        def detect():
            try:
                layout.detect(image, check)
            except Exception as error:
                errors.append(error)

        request = threading.Thread(target=detect, daemon=True)
        request.start()
        self.addCleanup(release.set)
        self.assertTrue(cancelled.wait(3))
        return layout, child, job, release, request, errors

    def test_a_page_turn_drains_the_old_request_and_restores_idle_cleanup(self):
        layout, child, job, release, request, errors = self.prepare_request()
        request.join(.05)
        self.assertTrue(request.is_alive())
        release.set()
        request.join(3)
        self.assertFalse(request.is_alive())
        self.assertIsInstance(errors[0], InterruptedError)
        child.kill.assert_not_called()
        self.assertIsNone(layout.talker)
        layout.timer.cancel()
        layout.last_used -= LAYOUT_IDLE_SECONDS
        layout._close_if_idle()
        job.close.assert_called_once()
        self.assertIsNone(layout.child)

    def test_a_stalled_child_is_reaped_before_cancellation_is_returned(self):
        with patch("worker.LAYOUT_CANCEL_GRACE_SECONDS", 0):
            layout, child, job, _, request, errors = self.prepare_request()
            request.join(3)
        self.assertFalse(request.is_alive())
        self.assertIsInstance(errors[0], InterruptedError)
        child.kill.assert_called_once()
        child.wait.assert_called_once()
        job.close.assert_called_once()
        self.assertIsNone(layout.child)
