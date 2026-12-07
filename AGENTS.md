# Glance — Agent Instructions

## Agent skills

### Issue tracker

GitHub Issues on `heyimteee/glance` via the `gh` CLI; every issue carries a triage label and at least one general category label. See `docs/agents/issue-tracker.md`.

### Triage labels

Default five-role vocabulary (`needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`). See `docs/agents/triage-labels.md`.

### Domain docs

Single-context layout: `GLOSSARY.md` at the repo root and `docs/adr/`. Use the glossary's terms in issues, ADRs, tests and code; read the ADRs that touch your area. See `docs/agents/domain.md`.

### Evidence

Generated gate dumps, captures and soak output are not committed. `scripts/evidence_archive.py`
writes them outside the checkout and keeps the newest three runs per tier; the live root and the
recovery of the pre-renewal dumps (git history plus a host-local copy) are documented in
`docs/evidence.md`. The frozen audit under
`docs/audit/2026-12/` and the small red proofs under `docs/red-proof/` are authored inputs, not
run output, and stay in the tree.

### Rust artifact hygiene

Keep the Mac free of stale Rust build artifacts. Run `scripts/prune-rust-artifacts.sh --dry-run` before/after a release gate or when the data volume is above ~80%; use `--apply` to delete stale worktree/shared targets, old Rune checkouts and obsolete toolchains. It scans `~/dev/glance-v13` (worktrees) and `~/dev/glance` (main checkout) by default, and always keeps the active/recent target, `glance-target-v12-base`, `glance-target-v133-final3`, the Rune checkout pinned in the repo `Cargo.toml`/`Cargo.lock`, source, `.git`, `Cargo.toml`/`Cargo.lock` and `dist`. The weekly LaunchAgent is installed by `scripts/install-macos-prune-rust.sh`; the release gate also runs the prune on exit. See `docs/agents/rust-artifacts.md`.
