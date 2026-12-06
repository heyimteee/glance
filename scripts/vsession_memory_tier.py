#!/usr/bin/env python3
"""The memory tier contract for Settings gate evidence.

ADR 0006 section 5: hidden-tier memory is deferred to the visible tier, never filtered or
silently passed. This module is the one place that decides which `GATE fail=` lines are memory
measurements (deferred) and which are contract failures, and it computes the measured
hidden-vs-visible offset when both logs exist.

It never certifies anything: `describe_hidden_memory()` always returns `certified: false`. The
visible log (or the visible calibration record) is the only certifier.
"""
import re

# The product spells a memory check as `target7 <metric> ...` in both tiers. These are the
# metric prefixes that measure absolute footprint/graphics; the controllers/telemetry and a
# missing-ceiling error are contract failures and stay in the gate result.
MEMORY_FAILURE_PREFIXES = (
    "target7 open_mb",
    "target7 after_mb",
    "target7 graphics",
    "target7 open_graphics",
    "target7 cycle=",
    "target7 three_cycle",
)

NUMBER = r"([0-9]+(?:\.[0-9]+)?)"


def gate_failures(text):
    """Every `GATE fail=` line in a Settings gate log, in order."""
    return re.findall(r"^GATE fail=(.+)$", text, re.M)


def is_memory_failure(failure):
    """Whether a gate failure is a deferred memory measurement."""
    return str(failure).startswith(MEMORY_FAILURE_PREFIXES)


def split_gate_failures(failures):
    """Split failures into (contract failures, deferred memory measurements).

    The deferred list keeps the original lines: reporting them is the point. The contract list
    is what may decide pass/fail in the hidden tier.
    """
    contract = []
    deferred = []
    for failure in failures:
        (deferred if is_memory_failure(failure) else contract).append(failure)
    return contract, deferred


def _number(pattern, text):
    match = re.search(pattern, text, re.M)
    return float(match.group(1)) if match else None


def parse_memory(text):
    """The measured memory numbers in one Settings gate log (missing values are None)."""
    return {
        "baseline_mb": _number(rf"^GATE baseline_mb={NUMBER}", text),
        "open_mb": _number(rf"^GATE memory_open_mb={NUMBER}", text),
        "open_graphics_mb": _number(rf"^GATE memory_open_mb=.*?open_graphics_mb={NUMBER}", text),
        "after_mb": _number(rf"^GATE memory_close .*?after_mb={NUMBER}", text),
        "close10_mb": _number(rf"^GATE close10_mb={NUMBER}", text),
        "close_graphics_mb": _number(rf"^GATE close10_mb=.*?graphics_mb={NUMBER}", text),
    }


def _delta(hidden, visible):
    if hidden is None or visible is None:
        return None
    return round(hidden - visible, 2)


def describe_hidden_memory(hidden_text, visible_text=None):
    """Build the deferred hidden-memory verdict, with an offset when a visible log is present.

    The offset is a measurement, not a ceiling and not a certification: `certified` is always
    false. `visible_text` must come from the same build as `hidden_text` for the offset to mean
    anything; the caller is responsible for that provenance.
    """
    hidden = parse_memory(hidden_text)
    verdict = {
        "tier": "deferred-to-visible",
        "certified": False,
        "hidden": hidden,
        "visible": None,
        "overhead": None,
        "failures": [
            failure for failure in gate_failures(hidden_text) if is_memory_failure(failure)
        ],
    }
    if visible_text is None:
        return verdict
    visible = parse_memory(visible_text)
    verdict["visible"] = visible
    verdict["overhead"] = {
        "baseline_mb": _delta(hidden["baseline_mb"], visible["baseline_mb"]),
        "open_mb": _delta(hidden["open_mb"], visible["open_mb"]),
        "closed_mb": _delta(hidden["close10_mb"], visible["close10_mb"]),
    }
    return verdict
