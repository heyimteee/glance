#!/usr/bin/env bash
# Documentation contract (#143).
#
# Docs are authoritative only when a stale fact fails a check. This script verifies the facts
# that have a mechanical source:
#
#   - template placeholders (outside the frozen audit evidence);
#   - the crate list and crate count against `Cargo.toml`;
#   - the Rune repository and revision against `Cargo.toml`;
#   - the release panic strategy against `Cargo.toml`;
#   - the regression ledger (no hardcoded counts; `--ledger-summary` computes them);
#   - the approved ceilings against `release.toml` (README and ADR 0006);
#   - the current parity scenario count against `notch_e2e.rs`;
#   - the ADR index (one row per ADR, one file per row);
#   - dead relative links and local workspace paths;
#   - the retired v1 plan and the #97 Settings focus contract.
#
# Historical release notes are kept, not rewritten: `docs/history/`, `docs/audit/` and the
# historical dossiers are exempt from current-fact checks. The retired plan must still be free of
# placeholders and must not prescribe `panic = "abort"`.
#
# Usage: scripts/check-docs.sh [--root DIR] [--ledger-summary]
set -uo pipefail

ROOT=""
LEDGER_SUMMARY=0
while [ "$#" -gt 0 ]; do
    case "$1" in
        --root)
            [ "$#" -ge 2 ] || { echo "check-docs: --root needs a directory" >&2; exit 2; }
            ROOT=$2
            shift 2
            ;;
        --ledger-summary)
            LEDGER_SUMMARY=1
            shift
            ;;
        --help|-h)
            sed -n '2,/^set -uo/p' "${BASH_SOURCE[0]}" | sed '$d'
            exit 0
            ;;
        *)
            echo "check-docs: unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

ROOT="${ROOT:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
if [ ! -d "${ROOT}" ]; then
    echo "check-docs: not a directory: ${ROOT}" >&2
    exit 2
fi
ROOT="$(cd "${ROOT}" && pwd)"
cd "${ROOT}"

errors=0
fail() {
    printf 'docs check: %s\n' "$*" >&2
    errors=$((errors + 1))
}
ok() {
    printf 'ok - %s\n' "$*"
}

# Print the ledger counts from the table. These are never stored in prose: a hand-maintained
# count conflicts every time two ledger branches add rows. `--ledger-summary` exposes them for
# humans and scripts, and the docs check only asserts that the prose has no hardcoded count.
ledger_counts() {
    local ledger=${1:-docs/regressions.md}
    local observed unproven total counts
    if [ ! -f "${ledger}" ]; then
        return 1
    fi
    counts="$(awk -F'|' '
        /^\| REG-[0-9]+ / || /^\| REG-T[0-9]+-/ {
            total++
            value = $(NF - 1)
            gsub(/^[[:space:]]+|[[:space:]]+$/, "", value)
            if (value ~ /^observed red/) observed++
            else if (value ~ /^unproven/) unproven++
        }
        END { printf "%d %d %d\n", observed + 0, unproven + 0, total + 0 }
    ' "${ledger}")"
    read -r observed unproven total <<<"${counts}"
    printf 'regression ledger: %s observed red, %s unproven, %s total\n' \
        "${observed}" "${unproven}" "${total}"
}

# Read one numeric value from release.toml. Missing values return nothing; the caller reports a
# named failure rather than falling back to a number.
toml_number() {
    local section=$1 key=$2
    awk -v want_section="[${section}]" -v want_key="${key}" '
        /^[[:space:]]*\[/ { in_section = ($0 == want_section); next }
        in_section {
            line = $0
            sub(/#.*/, "", line)
            if (split(line, parts, "=") >= 2) {
                name = parts[1]
                gsub(/[[:space:]]/, "", name)
                if (name == want_key) {
                    value = parts[2]
                    gsub(/[[:space:]]/, "", value)
                    print value
                    exit
                }
            }
        }
    ' release.toml
}

number_eq() {
    awk -v a="$1" -v b="$2" 'BEGIN { exit !(a + 0 == b + 0) }'
}

format_number() {
    awk -v n="$1" 'BEGIN { printf "%g", n }'
}

if [ "${LEDGER_SUMMARY}" -eq 1 ]; then
    ledger_counts || { echo "check-docs: docs/regressions.md is missing" >&2; exit 1; }
    exit 0
fi

current_docs() {
    printf '%s\n' README.md CHANGELOG.md GLOSSARY.md docs/architecture.md docs/ci.md
    if [ -d docs/adr ]; then
        find docs/adr -maxdepth 1 -name '*.md' | sort
    fi
    if [ -d docs/agents ]; then
        find docs/agents -maxdepth 1 -name '*.md' | sort
    fi
    find crates -maxdepth 2 -name README.md 2>/dev/null | sort
}

markdown_files() {
    find . -name '*.md' \
        -not -path './.git/*' \
        -not -path './target/*' \
        -not -path './vendor/*' \
        -not -path './docs/audit/*' \
        | sort
}

grep_docs() {
    local pattern=$1
    shift
    local files=()
    local file
    while IFS= read -r file; do
        files+=("${file}")
    done <<<"$(current_docs)"
    [ "${#files[@]}" -gt 0 ] || return 0
    grep -nE -- "${pattern}" "${files[@]}" 2>/dev/null || true
}

# 1. No unresolved template tokens outside the frozen audit.
placeholder_hits="$(grep -rnE --include='*.md' \
    --exclude-dir=.git --exclude-dir=target --exclude-dir=vendor --exclude-dir=audit \
    '<<[A-Z][A-Z0-9 _-]*>>' . 2>/dev/null || true)"
if [ -n "${placeholder_hits}" ]; then
    while IFS= read -r hit; do
        fail "unresolved placeholder: ${hit#./}"
    done <<<"${placeholder_hits}"
else
    ok "no unresolved template placeholders"
fi

# 2. The crate list in docs/architecture.md matches the workspace members.
members="$(awk '
    /^members[[:space:]]*=[[:space:]]*\[/ { in_members = 1; next }
    in_members && /\]/ { in_members = 0 }
    in_members {
        gsub(/[",[:space:]]/, "", $0)
        if ($0 != "") {
            sub(/^crates\//, "", $0)
            print
        }
    }
' Cargo.toml | sort -u)"
member_count="$(printf '%s\n' "${members}" | grep -c . || true)"
if [ ! -f docs/architecture.md ]; then
    fail "docs/architecture.md is missing"
    arch_members=""
else
    arch_members="$(grep -oE '^\|[[:space:]]*`glance-[a-z0-9-]+`' docs/architecture.md \
        | grep -oE 'glance-[a-z0-9-]+' | sort -u || true)"
fi
missing_members="$(comm -23 <(printf '%s\n' "${members}") <(printf '%s\n' "${arch_members}") || true)"
extra_members="$(comm -13 <(printf '%s\n' "${members}") <(printf '%s\n' "${arch_members}") || true)"
if [ -n "${missing_members}" ]; then
    while IFS= read -r crate; do
        fail "docs/architecture.md: crate table is missing ${crate} (source: Cargo.toml)"
    done <<<"${missing_members}"
fi
if [ -n "${extra_members}" ]; then
    while IFS= read -r crate; do
        fail "docs/architecture.md: crate table lists ${crate}, which is not a workspace member"
    done <<<"${extra_members}"
fi

# 3. The README names the same number of crates as Cargo.toml.
count_words="$(grep -oE '\b(one|two|three|four|five|six|seven|eight|nine|ten)-crate' README.md 2>/dev/null \
    | cut -d- -f1 | sort -u || true)"
expected_word=""
case "${member_count}" in
    1) expected_word=one ;;
    2) expected_word=two ;;
    3) expected_word=three ;;
    4) expected_word=four ;;
    5) expected_word=five ;;
    6) expected_word=six ;;
    7) expected_word=seven ;;
    8) expected_word=eight ;;
    9) expected_word=nine ;;
    10) expected_word=ten ;;
esac
if [ -z "${count_words}" ]; then
    fail "README.md: no '<number>-crate' statement found (Cargo.toml has ${member_count})"
else
    while IFS= read -r count_word; do
        [ -n "${count_word}" ] || continue
        if [ -n "${expected_word}" ] && [ "${count_word}" != "${expected_word}" ]; then
            fail "README.md: crate count says ${count_word}-crate but Cargo.toml has ${member_count} members"
        fi
    done <<<"${count_words}"
fi
if [ -z "${missing_members}" ] && [ -z "${extra_members}" ] && [ -n "${count_words}" ]; then
    ok "crate table and README count match Cargo.toml (${member_count} crates)"
fi

# 4. Rune source and revision come from Cargo.toml.
rune_line="$(grep -m1 -E '^rune[[:space:]]*=' Cargo.toml 2>/dev/null || true)"
rune_repo="$(printf '%s\n' "${rune_line}" \
    | sed -nE 's#.*git = "https://github.com/([^"]+)".*#\1#p')"
rune_rev="$(printf '%s\n' "${rune_line}" | sed -nE 's/.*rev = "([0-9a-f]+)".*/\1/p')"
if [ -z "${rune_repo}" ] || [ -z "${rune_rev}" ]; then
    fail "Cargo.toml: could not read the Rune repository and revision"
else
    rune_ok=1
    if ! grep -qF "github.com/${rune_repo}" docs/architecture.md 2>/dev/null; then
        fail "docs/architecture.md: Rune repository is not github.com/${rune_repo}"
        rune_ok=0
    fi
    if ! grep -qF "${rune_rev}" docs/architecture.md 2>/dev/null; then
        fail "docs/architecture.md: Rune revision is not ${rune_rev}"
        rune_ok=0
    fi
    if ! grep -qF "github.com/${rune_repo}" README.md 2>/dev/null; then
        fail "README.md: Rune repository is not github.com/${rune_repo}"
        rune_ok=0
    fi
    [ "${rune_ok}" -eq 1 ] && ok "Rune source and revision match Cargo.toml"
fi
while IFS= read -r hit; do
    [ -n "${hit}" ] && fail "stale Rune source: ${hit}"
done <<<"$(grep_docs 'anomalyco/rune')"
while IFS= read -r hit; do
    [ -n "${hit}" ] && fail "stale Rune revision: ${hit}"
done <<<"$(grep_docs 'b9a0563')"

# 5. The release panic strategy comes from Cargo.toml; abort is never prescribed.
panic="$(awk '
    /^\[profile\.release\]/ { release = 1; next }
    /^\[/ { release = 0 }
    release && /^panic[[:space:]]*=/ {
        gsub(/"/, "", $3)
        print $3
        exit
    }
' Cargo.toml)"
if [ -z "${panic}" ]; then
    fail "Cargo.toml: could not read [profile.release] panic"
else
    if ! grep -qF "panic = \"${panic}\"" docs/architecture.md 2>/dev/null; then
        fail "docs/architecture.md: release panic is not ${panic}"
    fi
    abort_hits="$(grep -rnE --include='*.md' \
        --exclude-dir=.git --exclude-dir=target --exclude-dir=vendor --exclude-dir=audit \
        --exclude=regressions.md \
        'panic[[:space:]]*=[[:space:]]*"abort"' . 2>/dev/null || true)"
    if [ -n "${abort_hits}" ]; then
        while IFS= read -r hit; do
            fail "retired panic=abort prescription: ${hit#./}"
        done <<<"${abort_hits}"
    else
        ok "release panic matches Cargo.toml (${panic}); no abort prescription"
    fi
fi

# 6. Approved ceilings come from release.toml. ADR 0006 records the approval; the README links
# to it and must not state a different current Settings ceiling.
open_mb="$(toml_number settings.memory open_mb)"
open_floor_mb="$(toml_number settings.memory open_floor_mb)"
closed_mb="$(toml_number settings.memory closed_mb)"
closed_floor_mb="$(toml_number settings.memory closed_floor_mb)"
graphics_mb="$(toml_number settings.memory graphics_mb)"
first_switch_ms="$(toml_number settings.latency first_switch_ms)"
first_switch_drops="$(toml_number settings.latency first_switch_drops)"
preview_ms="$(toml_number settings.latency preview_ms)"
preview_drops="$(toml_number settings.latency preview_drops)"
deep_mb="$(toml_number notch.memory deep_dormant_mb)"
deep_floor_mb="$(toml_number notch.memory deep_dormant_floor_mb)"
warm_mb="$(toml_number notch.memory warm_dormant_mb)"
warm_floor_mb="$(toml_number notch.memory warm_dormant_floor_mb)"
compact_mb="$(toml_number notch.memory compact_mb)"
compact_floor_mb="$(toml_number notch.memory compact_floor_mb)"
expanded_mb="$(toml_number notch.memory expanded_mb)"
expanded_floor_mb="$(toml_number notch.memory expanded_floor_mb)"
missing_release=""
for pair in \
    "settings.memory.open_mb:${open_mb}" \
    "settings.memory.open_floor_mb:${open_floor_mb}" \
    "settings.memory.closed_mb:${closed_mb}" \
    "settings.memory.closed_floor_mb:${closed_floor_mb}" \
    "settings.memory.graphics_mb:${graphics_mb}" \
    "settings.latency.first_switch_ms:${first_switch_ms}" \
    "settings.latency.first_switch_drops:${first_switch_drops}" \
    "settings.latency.preview_ms:${preview_ms}" \
    "settings.latency.preview_drops:${preview_drops}" \
    "notch.memory.deep_dormant_mb:${deep_mb}" \
    "notch.memory.deep_dormant_floor_mb:${deep_floor_mb}" \
    "notch.memory.warm_dormant_mb:${warm_mb}" \
    "notch.memory.warm_dormant_floor_mb:${warm_floor_mb}" \
    "notch.memory.compact_mb:${compact_mb}" \
    "notch.memory.compact_floor_mb:${compact_floor_mb}" \
    "notch.memory.expanded_mb:${expanded_mb}" \
    "notch.memory.expanded_floor_mb:${expanded_floor_mb}"; do
    case "${pair}" in
        *:) missing_release="${missing_release} ${pair%:}" ;;
    esac
done
if [ ! -f release.toml ]; then
    fail "release.toml is missing; ADR 0006 ceilings have no authoritative source"
elif [ -n "${missing_release}" ]; then
    fail "release.toml: missing ceiling value(s):${missing_release}"
else
    open_f="$(format_number "${open_mb}")"
    open_floor_f="$(format_number "${open_floor_mb}")"
    closed_f="$(format_number "${closed_mb}")"
    closed_floor_f="$(format_number "${closed_floor_mb}")"
    graphics_f="$(format_number "${graphics_mb}")"
    first_ms_f="$(format_number "${first_switch_ms}")"
    first_drops_f="$(format_number "${first_switch_drops}")"
    preview_ms_f="$(format_number "${preview_ms}")"
    preview_drops_f="$(format_number "${preview_drops}")"
    deep_f="$(format_number "${deep_mb}")"
    deep_floor_f="$(format_number "${deep_floor_mb}")"
    warm_f="$(format_number "${warm_mb}")"
    warm_floor_f="$(format_number "${warm_floor_mb}")"
    compact_f="$(format_number "${compact_mb}")"
    compact_floor_f="$(format_number "${compact_floor_mb}")"
    expanded_f="$(format_number "${expanded_mb}")"
    expanded_floor_f="$(format_number "${expanded_floor_mb}")"

    adr=docs/adr/0006-ceilings-policy.md
    if [ ! -f "${adr}" ]; then
        fail "docs/adr/0006-ceilings-policy.md is missing"
    else
        adr_text="$(tr '\n' ' ' <"${adr}" | sed -E 's/[[:space:]]+/ /g')"
        adr_ok=1
        expect_adr() {
            if ! printf '%s' "${adr_text}" | grep -Fq -- "$1"; then
                fail "ADR 0006 does not match release.toml: expected '$1'"
                adr_ok=0
            fi
        }
        expect_adr "Settings memory: **${open_floor_f}-${open_f} MB open / ${closed_floor_f}-${closed_f} MB closed / ${graphics_f} MB graphics**"
        expect_adr "Settings media first switch: **≤ ${first_ms_f} ms and ≤ ${first_drops_f} dropped frame"
        expect_adr "Settings Preview: **≤ ${preview_ms_f} ms and ≤ ${preview_drops_f} dropped frames**"
        expect_adr "Deep Dormant ${deep_floor_f}-${deep_f} MB / Warm Dormant ${warm_floor_f}-${warm_f} MB / Compact Pill ${compact_floor_f}-${compact_f} MB / Expanded Notch ${expanded_floor_f}-${expanded_f} MB"
        [ "${adr_ok}" -eq 1 ] && ok "ADR 0006 approved values match release.toml"
    fi

    # Current README lines (not the historical blockquotes or shipped roadmap rows) may state a
    # Settings ceiling only when it is one of the approved release.toml numbers.
    readme_hits="$(awk '
        /^[[:space:]]*>/ || /^[[:space:]]*- \[x\]/ { next }
        {
            line = $0
            if (match(line, /[0-9]+([.][0-9]+)?[[:space:]]*MB[^.]*Settings[^.]*(ceiling|budget)/) ||
                match(line, /Settings[^.]*(ceiling|budget)[^.]*[0-9]+([.][0-9]+)?[[:space:]]*MB/)) {
                print NR ":" line
            }
        }
    ' README.md)"
    if [ -n "${readme_hits}" ]; then
        readme_ok=1
        while IFS= read -r hit; do
            [ -n "${hit}" ] || continue
            line_no="${hit%%:*}"
            line_text="${hit#*:}"
            numbers="$(printf '%s\n' "${line_text}" \
                | grep -oE '[0-9]+([.][0-9]+)?[[:space:]]*MB' \
                | grep -oE '[0-9]+([.][0-9]+)?' || true)"
            for number in ${numbers}; do
                if ! number_eq "${number}" "${open_mb}" \
                    && ! number_eq "${number}" "${closed_mb}" \
                    && ! number_eq "${number}" "${graphics_mb}"; then
                    fail "README.md:${line_no}: Settings ceiling ${number} MB disagrees with release.toml (open ${open_f}, closed ${closed_f}, graphics ${graphics_f})"
                    readme_ok=0
                fi
            done
        done <<<"${readme_hits}"
        [ "${readme_ok}" -eq 1 ] && ok "README Settings ceilings match release.toml"
    else
        if grep -qF 'release.toml' README.md || grep -qF '0006-ceilings-policy.md' README.md; then
            ok "README states no Settings ceiling and links ADR 0006/release.toml"
        else
            fail "README.md: no Settings ceiling and no link to ADR 0006 or release.toml"
        fi
    fi
fi

# 7. The regression ledger never stores its counts in prose: a hand-maintained number conflicts
# whenever two ledger branches add rows. The counts are computed on demand instead.
if [ ! -f docs/regressions.md ]; then
    fail "docs/regressions.md is missing"
else
    hardcoded="$(grep -nE '([0-9]+ entries,[[:space:]]*[0-9]+ verified-red|[0-9]+ verified-red|^\*\*Coverage:\*\*.*[0-9])' \
        docs/regressions.md 2>/dev/null || true)"
    if [ -n "${hardcoded}" ]; then
        while IFS= read -r hit; do
            fail "docs/regressions.md:${hit}: hardcoded ledger count; run scripts/check-docs.sh --ledger-summary"
        done <<<"${hardcoded}"
    else
        ok "regression ledger has no hardcoded counts (use --ledger-summary)"
    fi
fi

# 7. The current parity scenario count is computed from notch_e2e.rs.
scenario_file="crates/glance-e2e/tests/notch_e2e.rs"
if [ ! -f "${scenario_file}" ]; then
    fail "${scenario_file} is missing"
else
    scenarios="$(grep -cE '^[[:space:]]*#\[test\]' "${scenario_file}" || true)"
    arch_scenarios="$(grep -oE 'Parity scenarios: \*\*[0-9]+\*\*' docs/architecture.md 2>/dev/null \
        | grep -oE '[0-9]+' | head -1 || true)"
    e2e_scenarios="$(grep -oE '\([0-9]+ scenarios' crates/glance-e2e/README.md 2>/dev/null \
        | grep -oE '[0-9]+' | head -1 || true)"
    if [ "${arch_scenarios}" != "${scenarios}" ]; then
        fail "docs/architecture.md: parity scenarios is '${arch_scenarios:-missing}', ${scenario_file} has ${scenarios}"
    fi
    if [ "${e2e_scenarios}" != "${scenarios}" ]; then
        fail "crates/glance-e2e/README.md: parity scenarios is '${e2e_scenarios:-missing}', ${scenario_file} has ${scenarios}"
    fi
    if [ "${arch_scenarios}" = "${scenarios}" ] && [ "${e2e_scenarios}" = "${scenarios}" ]; then
        ok "parity scenario count matches ${scenario_file} (${scenarios})"
    fi
fi

# 8. The ADR index has one row per ADR and every row resolves.
if [ ! -f docs/adr/README.md ]; then
    fail "docs/adr/README.md index is missing"
else
    adr_ok=1
    for adr in docs/adr/[0-9][0-9][0-9][0-9]-*.md; do
        [ -e "${adr}" ] || continue
        base="$(basename "${adr}")"
        if ! grep -qF "](${base})" docs/adr/README.md; then
            fail "ADR index: no row for ${base}"
            adr_ok=0
        fi
        if ! grep -qE '^- Status:' "${adr}"; then
            fail "${adr}: no '- Status:' line"
            adr_ok=0
        fi
        if ! grep -qE '^# ADR [0-9]{4} ' "${adr}"; then
            fail "${adr}: title is not '# ADR NNNN — ...'"
            adr_ok=0
        fi
    done
    while IFS= read -r target; do
        [ -n "${target}" ] || continue
        if [ ! -f "docs/adr/${target}" ]; then
            fail "docs/adr/README.md: index row points at missing ${target}"
            adr_ok=0
        fi
    done <<<"$(grep -oE '\]\([0-9]{4}-[^)]+\.md\)' docs/adr/README.md \
        | sed -E 's/^\]\(//; s/\)$//' || true)"
    [ "${adr_ok}" -eq 1 ] && ok "ADR index matches docs/adr"
fi

# 9. Relative links in docs resolve (the frozen audit is excluded).
link_ok=1
while IFS= read -r file; do
    while IFS= read -r target; do
        case "${target}" in
            http://*|https://*|mailto:*|file:*|'#'*|'') continue ;;
        esac
        target="${target%%#*}"
        [ -n "${target}" ] || continue
        case "${target}" in
            /*) path=".${target}" ;;
            *) path="$(dirname "${file}")/${target}" ;;
        esac
        if [ ! -e "${path}" ]; then
            fail "${file#./}: dead relative link ${target}"
            link_ok=0
        fi
    done < <(grep -oE '\]\([^)]*\)' "${file}" 2>/dev/null \
        | sed -E 's/^\]\(//; s/\)$//' || true)
done < <(markdown_files)
[ "${link_ok}" -eq 1 ] && ok "relative links in docs resolve"

# 10. Current docs do not name the local workspace or a retired plan.
path_ok=1
while IFS= read -r hit; do
    [ -n "${hit}" ] && { fail "local workspace path in current docs: ${hit}"; path_ok=0; }
done <<<"$(grep_docs '/home/tristan|notes/')"
if [ -e implementation_plan.md ]; then
    fail "implementation_plan.md is still at the root; it must be retired"
    path_ok=0
fi
if [ ! -f docs/history/v1-plan.md ]; then
    fail "docs/history/v1-plan.md is missing (the retired plan)"
    path_ok=0
elif ! grep -qF 'Frozen v1 plan' docs/history/v1-plan.md; then
    fail "docs/history/v1-plan.md: missing the frozen-plan banner"
    path_ok=0
fi
[ "${path_ok}" -eq 1 ] && ok "no local workspace paths; the v1 plan is retired"

# 11. Known stale claims fail, including the #97 Settings focus contract.
stale_ok=1
stale_patterns=(
    'four Cargo crates|stale crate count'
    'Settings yields and restores|stale Settings focus text (#97, ADR 0003)'
    'restores the previous app|stale Settings focus text (#97, ADR 0003)'
    'focus handoff/restore|stale Settings focus text (#97, ADR 0003)'
    'once workspace crates are scaffolded|stale scaffolding note'
)
for entry in "${stale_patterns[@]}"; do
    pattern="${entry%%|*}"
    reason="${entry#*|}"
    while IFS= read -r hit; do
        [ -n "${hit}" ] && { fail "${reason}: ${hit}"; stale_ok=0; }
    done <<<"$(grep_docs "${pattern}")"
done
[ "${stale_ok}" -eq 1 ] && ok "no known stale claims in current docs"

if [ "${errors}" -ne 0 ]; then
    printf 'docs check failed: %d problem(s)\n' "${errors}" >&2
    exit 1
fi
echo "docs check passed"
