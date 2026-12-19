#!/usr/bin/env python3
"""vsession_settled geometry: Rune's offscreen source window is not part of the comparison."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import vsession_settled as settled  # noqa: E402


def state(source_y):
    return {
        "cursor": "{900, 1161}",
        "windows": [
            {"window": 10, "class": settled.OVERLAY_CLASS, "frame": "{{560, 949}, {680, 220}}",
             "visible": True, "alpha": 1, "ignores_mouse": False},
            {"window": 11, "class": "WinitWindow", "frame": "{{560, %d}, {680, 220}}" % source_y,
             "visible": True, "alpha": 1},
            {"window": 12, "class": "NSStatusBarWindow", "frame": "{{1432, 1139}, {34, 30}}",
             "visible": True, "alpha": 1},
        ],
    }


class GeometryTest(unittest.TestCase):
    def test_source_window_origin_does_not_change_geometry(self):
        a = settled.parse_state_result(state(949))
        b = settled.parse_state_result(state(919))
        self.assertIsNotNone(a)
        self.assertEqual(a.geometry, b.geometry)
        self.assertNotIn("WinitWindow", a.geometry)

    def test_panel_and_other_windows_still_compared(self):
        a = settled.parse_state_result(state(949))
        self.assertIn(settled.OVERLAY_CLASS, a.geometry)
        self.assertIn("NSStatusBarWindow", a.geometry)
        moved = state(949)
        moved["windows"][2]["frame"] = "{{1400, 1139}, {34, 30}}"
        self.assertNotEqual(a.geometry, settled.parse_state_result(moved).geometry)


if __name__ == "__main__":
    unittest.main()
