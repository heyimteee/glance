#!/usr/bin/env python3
"""Behavioural tests for the typed harness client (ADR 0010).

A fake Unix-socket server plays the product; the client must pass a healthy Settings transcript
and fail, naming the row, when the product snapshot reports a completeness violation.
"""
import importlib.util
import json
import os
import socket
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts" / "vsession-harness.py"
SPEC = importlib.util.spec_from_file_location("vsession_harness", SCRIPT)
harness = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(harness)


def snapshot(violations=None, open_=True):
    return {
        "version": harness.PROTOCOL_VERSION,
        "settings": {"open": open_},
        "violations": violations or [],
    }


def response(payload, ok=True, error=None):
    body = {"version": harness.PROTOCOL_VERSION, "ok": ok, "snapshot": payload}
    if error is not None:
        body["error"] = error
    return body


class FakeServer(threading.Thread):
    def __init__(self, path, responder):
        super().__init__(daemon=True)
        self.path = path
        self.responder = responder
        self.ready = threading.Event()
        self.listener = None
        self.requests = []

    def run(self):
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(self.path)
        self.listener.listen(1)
        self.ready.set()
        try:
            connection, _ = self.listener.accept()
        except OSError:
            return
        with connection:
            pending = b""
            while True:
                chunk = connection.recv(65536)
                if not chunk:
                    break
                pending += chunk
                while b"\n" in pending:
                    line, pending = pending.split(b"\n", 1)
                    if not line.strip():
                        continue
                    request = json.loads(line)
                    self.requests.append(request)
                    reply = self.responder(request, len(self.requests))
                    if reply is None:
                        return
                    connection.sendall(json.dumps(reply).encode() + b"\n")

    def stop(self):
        if self.listener is not None:
            self.listener.close()


class HarnessClientTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.temp.name, "harness.sock")

    def tearDown(self):
        self.temp.cleanup()

    def serve(self, responder):
        server = FakeServer(self.path, responder)
        server.start()
        self.assertTrue(server.ready.wait(2.0), "fake server did not start")
        self.addCleanup(server.stop)
        return server

    def test_healthy_settings_scenario_checks_every_step(self):
        seen = []

        def responder(request, _count):
            op = request.get("op")
            if op == "act":
                action = request["action"]["act"]
                seen.append(action)
                open_ = action not in ("close",)
            elif op == "wait":
                open_ = request["predicate"]["predicate"] != "closed"
            else:
                open_ = True
            return response(snapshot(open_=open_))

        server = self.serve(responder)
        with harness.connect(self.path) as stream:
            passed, steps = harness.settings_scenario(stream, echo=lambda _line: None)
        self.assertTrue(passed)
        self.assertEqual(steps, 18)
        self.assertIn("open", seen)
        self.assertIn("reopen", seen)
        self.assertIn("close", seen)
        self.assertGreaterEqual(seen.count("show_page"), 3)

    def test_a_missing_row_fails_the_run_and_names_the_row(self):
        lines = []

        def responder(request, _count):
            if request.get("op") == "act":
                return response(
                    snapshot(
                        violations=[
                            {
                                "code": "missing",
                                "page": "general",
                                "row": "card-timing",
                                "detail": "expected card-timing",
                            }
                        ]
                    )
                )
            return response(snapshot())

        self.serve(responder)
        with harness.connect(self.path) as stream:
            passed, _steps = harness.settings_scenario(stream, echo=lines.append)
        self.assertFalse(passed)
        self.assertTrue(
            any("card-timing:missing" in line for line in lines),
            f"expected the row in the report, got {lines}",
        )

    def test_a_protocol_version_mismatch_is_refused(self):
        def responder(_request, _count):
            body = response(snapshot())
            body["version"] = harness.PROTOCOL_VERSION + 1
            return body

        self.serve(responder)
        with harness.connect(self.path) as stream:
            with self.assertRaises(harness.HarnessError) as caught:
                harness.snapshot(stream)
        self.assertIn("protocol version", str(caught.exception))

    def test_a_wait_timeout_fails_without_sleeping_in_the_client(self):
        def responder(request, _count):
            if request.get("op") == "wait":
                return response(
                    snapshot(open_=False),
                    ok=False,
                    error="wait timed out after 1 ms for Open",
                )
            return response(snapshot(open_=False))

        self.serve(responder)
        with harness.connect(self.path) as stream:
            with self.assertRaises(harness.HarnessError) as caught:
                harness.wait(stream, {"predicate": "open"}, 1)
        self.assertIn("timed out", str(caught.exception))

    def test_the_client_retries_until_the_socket_exists(self):
        def responder(_request, _count):
            return response(snapshot())

        self.serve(responder)
        with harness.connect(self.path, timeout=2.0) as stream:
            self.assertIn("settings", harness.snapshot(stream))


# REG-T105-1: see docs/regressions.md
class ClippingExplorerTests(unittest.TestCase):
    """The seeded clipping explorer (REG-T105-1): the same seed must replay the same plan."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.temp.name, "harness.sock")
        self.server = None

    def tearDown(self):
        if self.server is not None:
            self.server.stop()
        self.temp.cleanup()

    def serve(self, responder):
        self.server = FakeServer(self.path, responder)
        self.server.start()
        self.assertTrue(self.server.ready.wait(2.0), "fake server did not start")
        return self.server

    def test_the_plan_is_reproducible_from_the_seed(self):
        first = harness.clipping_plan(105, 3, 250, "mixed")
        again = harness.clipping_plan(105, 3, 250, "mixed")
        other = harness.clipping_plan(106, 3, 250, "mixed")
        self.assertEqual(first, again)
        self.assertNotEqual(first, other)
        for cycle in range(3):
            steps = [step["step"] for step in first if step["cycle"] == cycle]
            self.assertEqual(steps[0], "open")
            self.assertEqual(steps[-1], "close")
        self.assertTrue(all(0 <= step["delay_ms"] <= 250 for step in first))

    def test_the_minimal_plan_has_only_the_load_bearing_steps(self):
        plan = harness.clipping_plan(105, 2, 250, "minimal")
        self.assertEqual(
            [step["step"] for step in plan],
            ["open", "close", "open", "close"],
        )

    def test_a_clean_explorer_passes_every_cycle(self):
        self.serve(lambda _request, _count: response(snapshot()))
        lines = []
        with harness.connect(self.path) as stream:
            passed, opens = harness.clipping_explorer(
                stream, seed=105, cycles=3, max_delay_ms=0, echo=lines.append
            )
        self.assertTrue(passed)
        self.assertEqual(opens, 3)
        self.assertTrue(any(line.startswith("CLIPPING_PASS") for line in lines))

    def test_a_scroll_frame_violation_fails_naming_the_seed_cycle_and_step(self):
        opens = {"count": 0}

        def responder(request, _count):
            if request.get("op") == "act" and request["action"]["act"] == "open":
                opens["count"] += 1
                if opens["count"] == 2:
                    return response(
                        snapshot(
                            violations=[
                                {
                                    "code": "scroll-frame",
                                    "page": "general",
                                    "row": None,
                                    "detail": "scroll=24.0,175.0 450.0x285.0 "
                                    "expected=24.0,16.0 450.0x444.0",
                                }
                            ]
                        )
                    )
            return response(snapshot())

        self.serve(responder)
        lines = []
        with harness.connect(self.path) as stream:
            passed, _opens = harness.clipping_explorer(
                stream, seed=105, cycles=3, max_delay_ms=0, echo=lines.append
            )
        self.assertFalse(passed)
        self.assertTrue(
            any(
                "CLIPPING_VIOLATION seed=105 cycle=1 step=open" in line
                and "scroll-frame" in line
                for line in lines
            ),
            f"expected the seed/cycle/step in the report, got {lines}",
        )
        self.assertTrue(any(line.startswith("CLIPPING_FAIL seed=105") for line in lines))


if __name__ == "__main__":
    unittest.main()
