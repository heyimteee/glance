#!/bin/zsh
# REG-027 scenario (hover must still open while Settings is open BEHIND another app). Black-box: judged only from
# WindowServer window geometry (works on any build, old or new). Expected: fixed PASS, canary FAIL.
cd ~/dev/glance-v13
source /tmp/vsession.env
export VDRIVE_RAW=1
expanded() { ./winlist $PID | grep -q "w=680 h=220" }
settings_open() { ./winlist $PID | grep -q "w=720 h=500" }
./vdrive move $PID 900 600 1 >/dev/null
./vdrive move $PID 900 8 20 >/dev/null; sleep 1.5
expanded || { print "REG027 SETUP-FAIL notch did not expand on first hover"; exit 2 }
./vdrive click $PID 1146 26 10 >/dev/null; sleep 3
settings_open || { print "REG027 SETUP-FAIL gear did not open Settings"; exit 2 }
./vsession.zsh cmd resign >/dev/null; sleep 1          # another app became frontmost; Settings stays open behind it
./vdrive move $PID 900 600 20 >/dev/null; sleep 1.5
expanded && { print "REG027 SETUP-FAIL notch still expanded after pointer left"; exit 2 }
./vdrive move $PID 900 8 20 >/dev/null; sleep 2
if expanded; then print "REG027 PASS (hover opened with Settings behind another app)"; else print "REG027 FAIL (hover did not open with Settings behind another app)"; fi
./vdrive move $PID 900 600 20 >/dev/null
