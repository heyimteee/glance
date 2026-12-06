#!/bin/sh
# REG-T148-2: a failing matrix binary must still print its scenario log and a FAIL line with rc.
#
# The old script called the binary directly under `set -eu`; the nonzero status aborted the shell
# before RC handling, so the gate lost the only explanation of the failure. This fixture pins the
# reporting contract without starting a window or the virtual session.
set -eu
ROOT=${ROOT:?}
TMP=${TMP:?}
OUT="$TMP/matrix-failure"
mkdir -p "$OUT"
FAKE="$TMP/fake-settings-matrix"
cat >"$FAKE" <<'EOF'
#!/bin/sh
echo "fixture: scenario stdout"
echo "fixture: scenario stderr" >&2
exit 7
EOF
chmod +x "$FAKE"

set +e
VSESSION_MATRIX_BIN="$FAKE" VSESSION_MATRIX_TEST_FIXTURE=1 \
    VSESSION_MATRIX_OUT="$OUT" VSESSION_MATRIX_SCENARIO=first-open \
    sh "$ROOT/scripts/settings-interaction-matrix.sh" >"$OUT/stdout" 2>"$OUT/stderr"
rc=$?
set -e

if [ "$rc" -ne 7 ]; then
    echo "fixture: expected the binary's rc 7, got $rc" >&2
    cat "$OUT/stdout" "$OUT/stderr" >&2
    exit 1
fi
grep -q "fixture: scenario stdout" "$OUT/stdout" || {
    echo "fixture: scenario stdout was not replayed" >&2
    exit 1
}
grep -q "fixture: scenario stderr" "$OUT/stdout" || {
    echo "fixture: scenario stderr was not replayed" >&2
    exit 1
}
grep -q "settings matrix: FAIL rc=7 scenario=first-open" "$OUT/stderr" || {
    echo "fixture: the FAIL line with rc 7 is missing" >&2
    cat "$OUT/stderr" >&2
    exit 1
}

# A leaked fixture binary must not bypass the hidden-session preconditions.
set +e
VSESSION_MATRIX_BIN="$FAKE" VSESSION_MATRIX_OUT="$OUT/leaked" \
    sh "$ROOT/scripts/settings-interaction-matrix.sh" >"$OUT/leaked.out" 2>"$OUT/leaked.err"
rc=$?
set -e
if [ "$rc" -ne 64 ]; then
    echo "fixture: leaked VSESSION_MATRIX_BIN should be refused with 64, got $rc" >&2
    cat "$OUT/leaked.out" "$OUT/leaked.err" >&2
    exit 1
fi
grep -q "requires VSESSION_MATRIX_TEST_FIXTURE=1" "$OUT/leaked.err" || {
    echo "fixture: leaked fixture refusal message is missing" >&2
    cat "$OUT/leaked.err" >&2
    exit 1
}
echo "matrix failure reporting PASS"
