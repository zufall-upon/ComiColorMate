from pathlib import Path
import sys
import unittest
from unittest.mock import Mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from worker import PageLetters


class PageLettersTest(unittest.TestCase):
    def test_only_the_requested_page_creates_and_runs_the_detector(self):
        detector = Mock()
        detector.detect.return_value = {0: [], 1: [], 2: []}
        create = Mock(return_value=detector)
        letters = PageLetters(create)
        letters.submit(1, "previous page")
        letters.submit(2, "visible page")
        with self.assertRaises(InterruptedError):
            letters.wait(2, Mock(side_effect=InterruptedError))
        create.assert_not_called()
        self.assertIsNone(letters.ready(2))
        self.assertEqual(letters.wait(2, lambda: None), detector.detect.return_value)
        letters.wait(2, lambda: None)
        detector.detect.assert_called_once_with("visible page")
        letters.submit(3, "next page")
        letters.wait(3, lambda: None)
        create.assert_called_once_with()
        self.assertIsNone(letters.ready(2))
