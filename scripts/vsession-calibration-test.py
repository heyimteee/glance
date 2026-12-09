#!/usr/bin/env python3
"""Record-logic fixture for the reclassified REG-154 confirmation step."""
import importlib.util
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("vsession_calibration", ROOT / "scripts/vsession-calibration.py")
assert spec and spec.loader
cal = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cal)

TEXT = """\
REG154_APP path=/Users/tristan/dev/glance-v13/e2e-pre/dist/GlanceE2EPre.app bundle=com.heyimteee.glance.dev.e2epre sha256=90fff0c0c56d52108a4f8ee3c1dc33dac6cc40650262a25e7105bc5aee30c22c commit=453e07b
REAL run=0 mode=cold open=true keeps=true takes=true click=true row2=true row0=true switch=true popup=true speed=true preview=true rekey=true tab=true esc=true gear=true menu=true level=true reach=true front=true bottom_left=false
REAL_SUMMARY runs=6 keeps=6 takes=6 click=6 row2=6 row0=6 switch=6 popup=6 speed=5 preview=6 rekey=6 tab=6 esc=6 gear=6 menu=6 level=6 reach=6 front=6 bottom_left=0
"""

result = cal.parse_real_reg154(TEXT)
assert result["passed"] is True, result
assert result["runs"] == 6 and result["real_click_toggled"] == 6
assert result["switch_toggled"] == 6
assert result["app"]["commit"] == "453e07b"
assert result["app"]["bundle_id"] == "com.heyimteee.glance.dev.e2epre"
assert result["app"]["executable_sha256"].startswith("90fff0c0")
assert "confirmation" in result["expectation"]

missing = cal.parse_real_reg154("no summary here")
assert missing["passed"] is False

# A confirmation step must not fail merely because the real click toggled.
assert cal.parse_real_reg154(TEXT)["passed"]
print("calibration record logic PASS real_click_toggled=6 switch_toggled=6 app=453e07b")
