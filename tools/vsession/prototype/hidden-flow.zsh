#!/bin/zsh
# Full flow in HIDDEN mode (all test windows below the desktop, in-process routing):
# hover → expanded → gear → Settings → toggle → sidebar hover → Tab → Esc → hover again. Proves behaviour via the
# app's own logs/config, captures Settings in-process, and proves invisibility: WindowServer's topmost window at
# every test-window point is NOT the test app.
cd ~/dev/glance-v13
source /tmp/vsession.env
export VDRIVE_RAW=1
pass=0; fail=0
check() { if eval "$2"; then pass=$((pass+1)); print "PASS $1"; else fail=$((fail+1)); print "FAIL $1"; fi }
# Visibility (drawing, not routing): every test window must be strictly below the lowest full-screen
# wallpaper/backdrop window in the real stack.
below_wallpaper() {
  local lowest=$(/tmp/stack | awk '/^BG / && /1800x1169/ {for(i=1;i<=NF;i++) if($i ~ /^layer=/){split($i,a,"=");print a[2]}}' | sort -n | head -1)
  local bad=0
  for w in ${(f)"$(./winlist $PID)"}; do
    local layer=$(echo $w | sed -E 's/.* layer=([-0-9]+) .*/\1/')
    (( layer >= lowest )) && { bad=$((bad+1)); print "  ABOVE-WALLPAPER $w (lowest wallpaper layer $lowest)"; }
  done
  return $bad
}
visible_hits() {  # how many sample points over the test app's windows does WindowServer give to the test app?
  local n=0
  for w in ${(f)"$(./winlist $PID)"}; do
    local x=$(echo $w | sed -E 's/.* x=([-0-9]+) y=([-0-9]+) w=([0-9]+) h=([0-9]+).*/\1/') y=$(echo $w | sed -E 's/.* y=([-0-9]+) .*/\1/')
    local ww=$(echo $w | sed -E 's/.* w=([0-9]+) .*/\1/') hh=$(echo $w | sed -E 's/.* h=([0-9]+) .*/\1/')
    (( x < 0 || y < 0 )) && continue
    for fx in 0.1 0.5 0.9; do for fy in 0.1 0.5 0.9; do
      local px=$(( x + ww * fx )) py=$(( y + hh * fy ))
      ./vdrive route ${px%.*} ${py%.*} | grep -q "owner=.*($PID)" && n=$((n+1))
    done; done
  done
  print $n
}
./vdrive move $PID 900 600 1 >/dev/null
./vdrive move $PID 900 8 20 >/dev/null; sleep 1.5
check "hover expands notch" "grep 'code=hover.decision' $D/Logs/Glance.log | tail -3 | grep -q 'decision=disarm reason=expanded\|already-hovered'"
check "expanded notch unroutable" "[[ \$(visible_hits) == 0 ]]"
check "expanded notch drawn below wallpaper" "below_wallpaper"
./vdrive click $PID 1146 26 10 >/dev/null; sleep 3
check "gear opened Settings" "grep 'code=hover.decision' $D/Logs/Glance.log | tail -3 | grep -q settings-open"
check "Settings unroutable" "[[ \$(visible_hits) == 0 ]]"
check "Settings drawn below wallpaper" "below_wallpaper"
L=$(./axprobe hit $PID auto-switch | grep AXPROBE_TARGET); TX=$(echo $L | sed -E 's/.*\[([0-9]+),([0-9]+) ([0-9]+)x([0-9]+)\].*/\1/'); TY=$(echo $L | sed -E 's/.*\[([0-9]+),([0-9]+) .*/\2/')
before=$(grep -o 'auto_switch_display = [a-z]*' $D/config.toml 2>/dev/null || echo 'auto_switch_display = true')
./vdrive click $PID $((TX+20)) $((TY+12)) 10 >/dev/null; sleep 1
after=$(grep -o 'auto_switch_display = [a-z]*' $D/config.toml 2>/dev/null || echo missing)
check "toggle click persisted ($before -> $after)" "[[ '$before' != '$after' && '$after' != missing ]]"
./vdrive move $PID 100 796 8 >/dev/null; ./vdrive move $PID 100 828 4 >/dev/null; sleep 0.3
check "sidebar hover tracked" "grep -q 'VP track entered owner=GlanceSettingsSidebarRow' $D/vp.log"
./vdrive key $PID 48 >/dev/null; sleep 0.4
check "Tab moved focus" "grep 'VP state' $D/vp.log | tail -1 | grep -q 'first=NSPopUpButton'"
mkdir -p $D/hcap; ./vsession.zsh cmd "capture all $D/hcap" >/dev/null
check "hidden Settings captured" "grep 'VP capture' $D/vp.log | grep -v FAILED | tail -1 | grep -q 'coverage=1.00'"
./vdrive key $PID 53 >/dev/null; sleep 1.5
check "Esc closed Settings" "! ./winlist $PID | grep -q 'w=720 h=500'"
./vdrive move $PID 900 600 20 >/dev/null; sleep 1; ./vdrive move $PID 900 8 20 >/dev/null; sleep 1.5
check "hover works again after Esc" "grep 'code=hover.decision' $D/Logs/Glance.log | tail -4 | grep -q 'reason=expanded\|already-hovered'"
./vdrive move $PID 900 600 20 >/dev/null; sleep 1
print "HIDDEN-FLOW pass=$pass fail=$fail"
