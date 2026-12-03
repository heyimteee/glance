#!/bin/zsh
# Routing-oracle sweep: drives a running vsession (non-hidden, GLANCE_VORACLE=1) through dormant → hover → expanded
# → gear → Settings (active) → resign, sweeping dense grids; prints agreement stats.
cd ~/dev/glance-v13
source /tmp/vsession.env
export VDRIVE_RAW=1
./vdrive move $PID 900 600 1 >/dev/null
for y in 0 1 2 4 10 24 40 80 150 210 260; do ./vdrive move $PID 500 $y 4 >/dev/null; ./vdrive move $PID 1300 $y 80 >/dev/null; done
./vdrive move $PID 900 8 20 >/dev/null; sleep 1.5
for y in 0 2 4 10 20 40 60 120 200 218; do ./vdrive move $PID 556 $y 4 >/dev/null; ./vdrive move $PID 1244 $y 80 >/dev/null; done
./vdrive move $PID 900 8 10 >/dev/null; sleep 0.5
./vdrive click $PID 1146 26 10 >/dev/null; sleep 3
for y in 670 672 680 720 800 860 950 1050 1150 1166; do ./vdrive move $PID 0 $y 4 >/dev/null; ./vdrive move $PID 762 $y 60 >/dev/null; done
./vsession.zsh cmd resign >/dev/null
for y in 700 860 1100; do ./vdrive move $PID 0 $y 4 >/dev/null; ./vdrive move $PID 762 $y 60 >/dev/null; done
./vsession.zsh cmd activate >/dev/null
./vdrive move $PID 900 600 20 >/dev/null
./vsession.zsh cmd stats | grep stats
print "mismatches=$(grep -c 'ORACLE MISMATCH' $D/vp.log)"
grep "ORACLE MISMATCH" $D/vp.log | head -${1:-8} | cut -c1-210
