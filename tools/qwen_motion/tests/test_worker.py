from pathlib import Path
import sys
import unittest
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from worker import PageLetters


class PageLettersTest(unittest.TestCase):
    def test_a_failed_prewarm_still_allows_lettering_on_demand(self):
        found = {0: [], 1: [], 2: []}
        detect = Mock(return_value=found)
        prewarm = Mock(side_effect=OSError("unavailable on first attempt"))
        letters = PageLetters(detect, prewarm)
        letters.submit(1, "page")
        prewarm.assert_called_once_with()
        detect.assert_not_called()
        self.assertEqual(letters.wait(1, lambda: None), found)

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
