# Rust artifact hygiene

Glance development produces three kinds of large, rebuildable Rust artifacts on the Mac:

- per-worktree `target/` directories,
- shared `CARGO_TARGET_DIR` directories such as `glance-target-*`,
- old `cargo` git checkouts and obsolete `rustup` toolchains.

They are not source and should not accumulate indefinitely. The workflow now has a
single safe cleanup path.

## The script

`scripts/prune-rust-artifacts.sh`:

- **Dry-run by default.** Nothing is deleted without `--apply`.
- Scans the current Mac layout by default: `~/dev/glance-v13` (worktrees) and
  `~/dev/glance` (main checkout). `--root PATH` overrides the defaults and is repeatable.
- Removes worktree/shared targets older than `--age-days` (default `7`) that are not
  active. A target is active if a running test binary/app references it or `lsof`
  sees open files under it.
- **Skips the entire run if any `cargo` or `rustc` process is alive.** macOS `ps`
  does not expose a process environment, so `CARGO_TARGET_DIR` cannot be read
  reliably; a live cargo/rustc may be using any shared target. The weekly 03:30
  job will simply run the next week.
- Keeps every `--keep` basename (defaults `glance-target-v12-base` and
  `glance-target-v133-final3`, the final-gate caches), recent targets, the current Rune
  checkout, the active/default/stable and project `1.100.0` toolchains.
- Removes old Rune/cargo git checkouts older than `--toolchain-age-days` (default
  `30`) except the rev pinned in the `Cargo.toml`/`Cargo.lock` of any repo under the
  roots. The rev is read from the files, never hard-coded. If a Rune checkout exists but
  no pinned rev can be read, `--apply` refuses with exit 2 instead of guessing.
- Optionally prunes registry cache files older than 30 days with `--cargo-cache`.
- Refuses any path outside the worktree roots, shared target glob, cargo checkouts,
  or rustup toolchains. It never touches source, `.git`, `Cargo.toml`, `dist`, or
  the installed app.
- Prints a size/age report and the data-volume free space before/after.

Examples:

```sh
scripts/prune-rust-artifacts.sh                 # dry-run
scripts/prune-rust-artifacts.sh --apply         # delete stale targets
scripts/prune-rust-artifacts.sh --apply --age-days 14 --keep glance-target-v12-base
scripts/prune-rust-artifacts.sh --root ~/dev/glance-v13 --dry-run
scripts/prune-rust-artifacts.sh --cargo-cache --apply
```

## Weekly LaunchAgent

Install once on the Mac:

```sh
scripts/install-macos-prune-rust.sh
```

That creates `~/Library/LaunchAgents/com.heyimteee.glance.prune-rust.plist` and installs a
stable copy of the script at
`~/Library/Application Support/com.heyimteee.glance/prune-rust-artifacts.sh` (so deleting a
release worktree cannot break the job). It runs:

```sh
prune-rust-artifacts.sh --apply --age-days 7 \
  --keep glance-target-v12-base --keep glance-target-v133-final3 --quiet
```

every **Sunday at 03:30 local**, with logs in `~/Library/Logs/glance-prune-rust.log`.
The current/active target is skipped even if it is older than the age. Re-run
`scripts/install-macos-prune-rust.sh` after changing the prune script to refresh the
installed copy.

## Gate hook

`scripts/verify-release-gate.sh` runs the same prune on exit (trap), scoped with
`--root` to the gate's own checkout so the pinned Rune rev is read from that
`Cargo.toml`/`Cargo.lock`. The gate's active target is skipped; both final-gate caches are
kept; old targets are collected after the run. The hook never changes the gate's exit status.

## What not to do

- Do not `rm -rf` source, `.git`, `dist`, `Cargo.toml`/`Cargo.lock`, or the installed
  `/Applications/Glance.app`.
- Do not remove the current Rune checkout or the active `1.100.0` toolchain.
- Do not clean the final `glance-target-v12-base` or `glance-target-v133-final3` cache with
  this script.
- Do not run `--apply` in the middle of a `cargo` build; the active check handles
  normal cases, but the dry-run is the safe first step.
