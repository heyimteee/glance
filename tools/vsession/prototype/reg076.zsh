#!/bin/zsh
# REG-076 scenario (a real-path click on a Settings control must change it). Black-box: Settings opened through the
# test build's own status menu (setup), then an INJECTED routed click on the auto-switch toggle; judged by the
# toggle's AX value. Expected: fixed PASS, REG-076 canary FAIL.
cd ~/dev/glance-v13
source /tmp/vsession.env
export VDRIVE_RAW=1
./axprobe pressextra $PID >/dev/null 2>&1; sleep 1.2
./axprobe pressmenu $PID "Settings" >/dev/null 2>&1; sleep 3
val() { ./axprobe dump $PID | grep "id=.auto-switch." | sed -E "s/.*value=.([01]).*/\1/" }
v0=$(val)
[[ -n $v0 ]] || { print "REG076 SETUP-FAIL Settings/toggle not found"; exit 2 }
L=$(./axprobe hit $PID auto-switch | grep AXPROBE_HIT)
X=$(echo $L | sed -E "s/.*at=\(([0-9.]+),.*/\1/"); Y=$(echo $L | sed -E "s/.*,([0-9.]+)\).*/\1/")
./vdrive move $PID ${X%.*} ${Y%.*} 6 >/dev/null; sleep 0.2
./vdrive click $PID ${X%.*} ${Y%.*} 1 >/dev/null; sleep 1
v1=$(val)
if [[ $v0 != $v1 ]]; then print "REG076 PASS (toggle $v0 -> $v1)"; else print "REG076 FAIL (toggle stayed $v0)"; fi
