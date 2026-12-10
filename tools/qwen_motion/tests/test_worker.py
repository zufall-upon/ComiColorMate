from pathlib import Path
from io import BytesIO
import pickle
import struct
import sys
import threading
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import layout_worker
from worker import LayoutChild, LAYOUT_IDLE_SECONDS, PageLetters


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
