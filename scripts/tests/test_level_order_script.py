#!/usr/bin/env python3
"""Static contract for `scripts/settings-level-order.swift`.

The visible WindowServer order check needs macOS (AppKit, CoreGraphics) to compile and a real
desktop to run, so this Linux suite pins the two contracts that regressed by reading:

  * the app under test is never guessed from a stale checkout (`--app` or `GLANCE_LEVEL_APP`);
  * the pointer is warped back only while the script still owns it, never after the user took it.
"""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/settings-level-order.swift"


def source() -> str:
    return SCRIPT.read_text(encoding="utf-8")


def function_body(text: str, name: str) -> str:
    marker = f"func {name}("
    start = text.index(marker)
    rest = text[start + len(marker):]
    end = rest.find("\nfunc ")
    return rest if end == -1 else rest[:end]


class LevelOrderAppPathTest(unittest.TestCase):
    def test_the_app_is_required_and_never_guessed(self):
        text = source()
        self.assertNotIn("155-ab", text, "the old 155-ab checkout fallback is back")
        self.assertNotIn("AB155new", text, "the old AB155new app fallback is back")
        self.assertNotIn("t84", text, "a t84 app fallback is back")

        block = text[text.index("let appPath"): text.index("let appURL")]
        self.assertIn('arg("--app")', block, "--app is not read")
        self.assertIn("GLANCE_LEVEL_APP", block, "GLANCE_LEVEL_APP is not read")
        self.assertIn("missing --app", block, "an unset app path is not a named refusal")
        self.assertNotIn(".app", block, "the app path still has a guessed default")


class LevelOrderCursorTest(unittest.TestCase):
    def test_the_cursor_warp_is_guarded_by_the_user_returning(self):
        text = source()
        self.assertIn("var userReturned = false", text)
        self.assertIn("var placedCursor: CGPoint?", text)
        self.assertIn("GLANCE_USER_INPUT_WATCH", text)
        self.assertNotIn(
            "CGWarpMouseCursorPosition(savedCursor)",
            text,
            "a restore path still warps the saved cursor unguarded",
        )

        note = function_body(text, "noteUserReturn")
        self.assertIn("cursorMovedAway()", note, "the user's pointer movement is not checked")
        self.assertIn("watchFileShowsUserInput()", note, "the listen-only watch file is not checked")

        moved = function_body(text, "cursorMovedAway")
        self.assertIn("placedCursor", moved, "the placed pointer is not compared")
        self.assertIn("> 3", moved, "the 3 px return threshold is gone")

        watch = function_body(text, "watchFileShowsUserInput")
        self.assertIn("GLANCE_USER_INPUT_WATCH", watch)

        restore_cursor = function_body(text, "restoreCursorIfAllowed")
        guard = restore_cursor.index("guard !userReturned, pendingSignal == 0 else { return }")
        warp = restore_cursor.index("CGWarpMouseCursorPosition(cursor)")
        self.assertLess(guard, warp, "the cursor is warped before the user-return guard")

        restore = function_body(text, "restore")
        self.assertIn("restoreCursorIfAllowed()", restore, "restore() bypasses the guard")
        after_click = text[text.index("sleepMs(500)"):]
        self.assertIn(
            "restoreCursorIfAllowed()",
            after_click,
            "the post-click path bypasses the guard",
        )


if __name__ == "__main__":
    unittest.main()
