#!/bin/zsh
# vsession.zsh start <app-bundle> [extra env...] | stop | info
# Launches a Glance TEST build (never /Applications/Glance.app) with the virtual input library, an isolated data
# root, a temp HOME-free QA placement dir, and records state in /tmp/vsession.env. Not via nohup/env (SIP strips DYLD).
set -u
cd ~/dev/glance-v13
S=/tmp/vsession.env
case ${1:-} in
start)
  APP=$2; shift 2
  [[ $APP == /Applications/* ]] && { echo "refusing production app"; exit 64 }
  BIN="$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")"
  BID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$APP/Contents/Info.plist")
  [[ $BID == com.heyimteee.glance ]] && { echo "refusing production bundle id"; exit 64 }
  D=$(mktemp -d /tmp/glance-vs.XXXX); Q=$(mktemp -d /tmp/glance-vsq.XXXX)
  mkdir -p $D/home
  # HOME is ALSO isolated: a build that predates GLANCE_DATA_DIR (or ignores it) still cannot reach real data.
  env_args=(HOME=$D/home GLANCE_DATA_DIR=$D GLANCE_SETTINGS_QA_DIR=$Q GLANCE_VPOINTER_LOG=$D/vp.log GLANCE_VPOINTER_CMD=$D/vp.cmd DYLD_INSERT_LIBRARIES=$PWD/vpointer.dylib "$@")
  for kv in $env_args; do export "$kv"; done
  "$BIN" > $D/stdout.log 2>&1 &!
  for kv in $env_args; do unset "${kv%%=*}"; done
  sleep 6
  PID=$(pgrep -f "^$BIN" | head -1)
  print "PID=$PID\nD=$D\nQ=$Q\nBIN='$BIN'" > $S
  rm -f /tmp/vdrive.$PID
  grep -q "VP installed pid=$PID" $D/vp.log && echo "VSESSION started pid=$PID data=$D" || { echo "VSESSION vpointer NOT loaded"; exit 1 }
  ;;
stop)
  [[ -f $S ]] || exit 0
  source $S
  ps -p $PID -o command= | grep -qF "${BIN}" && kill -TERM $PID
  sleep 2; ps -p $PID >/dev/null && echo "VSESSION still running" || echo "VSESSION stopped pid=$PID"
  rm -rf $D $Q /tmp/vdrive.$PID $S
  ;;
info) cat $S ;;
esac
# vsession.zsh cmd "<command line>"  — send a command to the running session's vpointer FIFO and wait for it.
if [[ ${1:-} == cmd ]]; then
  source $S
  n=$(grep -c "VP cmd-done" $D/vp.log)
  print -r -- "$2" > $D/vp.cmd
  for i in {1..50}; do (( $(grep -c "VP cmd-done" $D/vp.log) > n )) && break; sleep 0.1; done
  grep -E "VP (capture|cmd |win |stats)" $D/vp.log | tail -6
fi
