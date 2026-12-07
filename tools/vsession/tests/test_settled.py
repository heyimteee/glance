#!/usr/bin/env python3
"""Behavioural tests for the settled overlay-input observation (REG-T151-1).

The fixtures are the recorded last `source=regions` lines and the immediately following
`source=flip` line from the two hidden runs the release gate stopped on at 2026-12-07
10:59 local (03:59Z): the `all` run published 82 region traces and its last line said
`ignore=false`; the `minimal` run published one region trace that said `ignore=true`, and
the next line was the observe's `flip ... ignore=false`. The panel accepted the pointer in
both runs; the old comparison raced the pre-observe field.
"""

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "scripts"))
import vsession_settled as settled  # noqa: E402

# REG-T151-1: recorded 2026-12-07T03:59:38Z-fidelity-all, last region trace.
ALL_TRACE = (
    "overlay-input source=regions window=232836 kind=0 event=CGPoint { x: 0.0, y: 0.0 } "
    "cursor=CGPoint { x: 900.0, y: 1161.0 } local=(340.0, 8.0) "
    "frame=CGRect { origin: CGPoint { x: 560.0, y: 949.0 }, "
    "size: CGSize { width: 680.0, height: 220.0 } } "
    "input=Regions buttons=0 captured=false ignore=false regions=[[20.0, 0.0, 660.0, 190.0]]"
)

# Recorded 2026-12-07T03:59:46Z-fidelity-minimal, its only region trace.
MINIMAL_TRACE = (
    "overlay-input source=regions window=232850 kind=0 event=CGPoint { x: 0.0, y: 0.0 } "
    "cursor=CGPoint { x: 900.0, y: 1161.0 } local=(340.0, 8.0) "
    "frame=CGRect { origin: CGPoint { x: 560.0, y: 949.0 }, "
    "size: CGSize { width: 680.0, height: 220.0 } } "
    "input=Regions buttons=0 captured=false ignore=true regions=[[20.0, 0.0, 660.0, 190.0]]"
)

# The very next line in the minimal run: the observe that applies the region flips the panel.
MINIMAL_FLIP = (
    "overlay-input source=flip window=232850 kind=0 event=CGPoint { x: 0.0, y: 0.0 } "
    "cursor=CGPoint { x: 900.0, y: 1161.0 } local=(340.0, 8.0) "
    "frame=CGRect { origin: CGPoint { x: 560.0, y: 949.0 }, "
    "size: CGSize { width: 680.0, height: 220.0 } } "
    "input=Regions buttons=0 captured=false ignore=false regions=[[20.0, 0.0, 660.0, 190.0]]"
)

HOVER = "\n".join([
    "source=armed decision=disarm reason=pointer-outside",
    "source=pointer decision=arm reason=warm-dormant",
    "source=prewarm decision=arm reason=reveal",
    "source=monitor decision=disarm reason=expanded",
    "source=pointer decision=suppress reason=already-hovered",
])

# Shape of the dylib's `state` result; the frame/cursor are the recorded values from the runs.
STATE = {
    "active": False,
    "other_front": True,
    "key_window": 0,
    "main_window": 0,
    "first_responder": "-",
    "hidden": False,
    "routing_enabled": True,
    "activation_grant": False,
    "monitors": 0,
    "windows": [
        {
            "window": 232850,
            "class": "RuneOverlayPanel",
            "visible": True,
            "onscreen": True,
            "occlusion": True,
            "level": 1,
            "intended_level": 1,
            "alpha": 1.0,
            "opaque": False,
            "ignores_mouse": False,
            "key": False,
            "main": False,
            "frame": "{{560, 949}, {680, 220}}",
        },
        {
            "window": 4294967296,
            "class": "IgnoredPrivateWindow",
            "visible": True,
            "onscreen": False,
            "occlusion": True,
            "level": 1,
            "intended_level": 1,
            "alpha": 1.0,
            "opaque": False,
            "ignores_mouse": True,
            "key": False,
            "main": False,
            "frame": "{{0, 0}, {1, 1}}",
        },
    ],
    "cursor": "{900, 1161}",
    "buttons": 0,
}

GEOMETRY = "RuneOverlayPanel {{560, 949}, {680, 220}} visible=True alpha=1.0"


def observation(trace_text, ignores_mouse):
    trace = settled.parse_region_line(trace_text)
    assert trace is not None
    return settled.Observation(
        run_dir="fixture",
        frame=trace.frame,
        regions=trace.regions,
        trace_ignore=trace.trace_ignore,
        ignores_mouse=ignores_mouse,
        cursor_local=(340.0, 8.0),
        pointer_inside=settled.point_inside(trace.regions, (340.0, 8.0)),
        geometry=GEOMETRY,
        hover=HOVER,
        wake={"content": 1.106, "settled": 1.475},
        settled_s=0.5,
    )


class RegionTraceTest(unittest.TestCase):
    def test_recorded_flip_proves_the_region_trace_flag_is_pre_observe(self):
        trace = settled.parse_region_line(MINIMAL_TRACE)
        flip = settled.parse_region_line(MINIMAL_FLIP)
        self.assertTrue(trace.trace_ignore)
        self.assertFalse(flip.trace_ignore)
        self.assertEqual(trace.frame, flip.frame)
        self.assertEqual(trace.regions, flip.regions)
        self.assertEqual(trace.local, flip.local)

    def test_recorded_all_and_minimal_region_sets_and_frames_agree(self):
        all_trace = settled.parse_region_line(ALL_TRACE)
        minimal_trace = settled.parse_region_line(MINIMAL_TRACE)
        self.assertEqual(all_trace.frame, minimal_trace.frame)
        self.assertEqual(all_trace.regions, minimal_trace.regions)
        # The old guard compared this pre-observe field and stopped the gate.
        self.assertNotEqual(all_trace.trace_ignore, minimal_trace.trace_ignore)


class SettledComparisonTest(unittest.TestCase):
    # REG-T151-1
    def test_one_line_trace_says_ignore_true_but_settled_panel_accepts(self):
        all_observation = observation(ALL_TRACE, ignores_mouse=False)
        minimal_observation = observation(MINIMAL_TRACE, ignores_mouse=False)
        self.assertFalse(all_observation.trace_ignore)
        self.assertTrue(minimal_observation.trace_ignore)
        self.assertEqual(settled.compare(all_observation, minimal_observation), [])

    def test_settled_panel_that_does_not_accept_the_pointer_fails(self):
        all_observation = observation(ALL_TRACE, ignores_mouse=False)
        minimal_observation = observation(MINIMAL_TRACE, ignores_mouse=True)
        failures = settled.compare(all_observation, minimal_observation)
        self.assertTrue(any("does not accept the pointer after settling" in line
                            for line in failures), failures)
        self.assertTrue(any("ignores_mouse=true" in line for line in failures), failures)

    def test_settled_panel_that_is_accepting_in_neither_half_still_fails(self):
        # The old diff also passed when both stale traces said ignore=true; the settled
        # comparison must not.
        left = observation(ALL_TRACE, ignores_mouse=True)
        right = observation(MINIMAL_TRACE, ignores_mouse=True)
        failures = settled.compare(left, right)
        self.assertEqual(len([line for line in failures if "does not accept" in line]), 2)

    def test_pointer_outside_the_settled_regions_fails(self):
        left = observation(ALL_TRACE, ignores_mouse=False)
        right = settled.Observation(
            run_dir="fixture", frame=(560.0, 949.0, 680.0, 220.0), regions=(),
            trace_ignore=True, ignores_mouse=False, cursor_local=(5.0, 5.0),
            pointer_inside=False, geometry=GEOMETRY, hover=HOVER, wake={}, settled_s=0.5,
        )
        failures = settled.compare(left, right)
        self.assertTrue(any("outside the settled hit regions" in line for line in failures),
                        failures)

    def test_region_difference_beyond_tolerance_fails(self):
        left = observation(ALL_TRACE, ignores_mouse=False)
        right = observation(MINIMAL_TRACE, ignores_mouse=False)
        shifted = settled.Observation(
            run_dir=right.run_dir, frame=right.frame,
            regions=((20.0, 0.0, 660.0, 191.0),), trace_ignore=right.trace_ignore,
            ignores_mouse=right.ignores_mouse, cursor_local=right.cursor_local,
            pointer_inside=True, geometry=right.geometry, hover=right.hover,
            wake=right.wake, settled_s=right.settled_s,
        )
        failures = settled.compare(left, shifted)
        self.assertTrue(any("Rune regions differ" in line for line in failures), failures)


class StateSeamTest(unittest.TestCase):
    def test_state_result_reads_the_overlay_panel_flag_and_local_pointer(self):
        overlay = settled.parse_state_result(STATE)
        self.assertIsNotNone(overlay)
        self.assertEqual(overlay.frame, (560.0, 949.0, 680.0, 220.0))
        self.assertFalse(overlay.ignores_mouse)
        self.assertEqual(overlay.cursor_local, (340.0, 8.0))
        self.assertEqual(overlay.geometry, GEOMETRY)

    def test_split_tty_window_is_ignored(self):
        overlay = settled.parse_state_result(STATE)
        self.assertNotIn("IgnoredPrivateWindow", overlay.geometry)


class SettleTrackerTest(unittest.TestCase):
    def sample(self, at, trace_text=MINIMAL_TRACE, wake=None, ignores_mouse=False):
        return settled.Sample(
            at=at,
            trace=settled.parse_region_line(trace_text),
            wake={"content": 1.106, "settled": 1.475} if wake is None else wake,
            overlay=settled.parse_state_result(
                dict(STATE, windows=[dict(STATE["windows"][0], ignores_mouse=ignores_mouse)])
            ),
            hover=HOVER,
            expanded_at=100.0,
        )

    def test_one_line_fast_expansion_settles_without_a_wake_line(self):
        # The recorded 1-line runs had no grow spring, so no GLANCE_WAKE_TRACE settled line;
        # the product's reason=expanded decision plus a quiet region/flag window is enough.
        tracker = settled.SettleTracker(stable=0.3)
        self.assertIsNone(tracker.feed(self.sample(0.0, wake={})))
        self.assertIsNone(tracker.feed(self.sample(0.2)))
        observation = tracker.feed(self.sample(0.36))
        self.assertIsNotNone(observation)
        # The recorded one-line run: stale trace flag, accepting panel.
        self.assertTrue(observation.trace_ignore)
        self.assertFalse(observation.ignores_mouse)
        self.assertTrue(observation.pointer_inside)
        self.assertEqual(observation.regions, ((20.0, 0.0, 660.0, 190.0),))

    def test_waits_while_the_notch_is_not_expanded(self):
        tracker = settled.SettleTracker(stable=0.3)
        not_expanded = self.sample(0.0, wake={})
        not_expanded = settled.Sample(
            at=0.0, trace=not_expanded.trace, wake={}, overlay=not_expanded.overlay,
            hover="source=armed decision=disarm reason=pointer-outside", expanded_at=None,
        )
        self.assertIsNone(tracker.feed(not_expanded))
        self.assertIn("this hover did not expand", tracker.last_seen)

    def test_a_historical_expansion_does_not_count_for_this_hover(self):
        tracker = settled.SettleTracker(stable=0.3, since=200.0)
        stale = self.sample(0.0, wake={})
        stale = settled.Sample(
            at=0.0, trace=stale.trace, wake={}, overlay=stale.overlay, hover=stale.hover,
            expanded_at=100.0,
        )
        self.assertIsNone(tracker.feed(stale))
        self.assertIn("this hover did not expand", tracker.last_seen)

    def test_keeps_waiting_while_the_region_keeps_changing(self):
        tracker = settled.SettleTracker(stable=0.3)
        for index in range(20):
            width = 660.0 + index
            trace = MINIMAL_TRACE.replace("660.0, 190.0", "{:.1f}, 190.0".format(width))
            self.assertIsNone(tracker.feed(self.sample(index * 0.1, trace_text=trace)))
        self.assertIn("regions=", tracker.last_seen)

    def test_settles_even_when_the_panel_never_accepts_the_pointer(self):
        tracker = settled.SettleTracker(stable=0.3)
        self.assertIsNone(tracker.feed(self.sample(0.0, ignores_mouse=True)))
        self.assertIsNone(tracker.feed(self.sample(0.2, ignores_mouse=True)))
        observation = tracker.feed(self.sample(0.4, ignores_mouse=True))
        self.assertIsNotNone(observation)
        self.assertTrue(observation.ignores_mouse)

    def test_deadline_reports_a_clear_timeout(self):
        now = [0.0]

        def clock():
            return now[0]

        def sleep(seconds):
            now[0] += seconds

        with tempfile.TemporaryDirectory() as directory:
            ctl = Path(directory) / "failing-ctl"
            ctl.write_text("#!/bin/sh\nexit 1\n")
            ctl.chmod(0o755)
            with self.assertRaises(settled.SettleError) as raised:
                settled.wait_settled(
                    Path(directory), ctl, deadline=0.2, stable=0.3,
                    clock=clock, sleep=sleep,
                )
        self.assertIn("no settled expanded notch within 0.2 s", str(raised.exception))


if __name__ == "__main__":
    unittest.main()
