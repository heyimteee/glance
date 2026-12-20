# Contributing to Glance

Thank you for your interest in Glance. This guide covers how to set up the project, report issues, verify changes and submit pull requests.

## Before you start

- Read the [README](README.md), the [architecture overview](docs/architecture.md) and the [glossary](GLOSSARY.md).
- Read the [Architecture Decision Records](docs/adr/README.md) that touch the area you are changing. An implementation that contradicts an ADR must amend the ADR in the same change.
- Follow the [Code of Conduct](CODE_OF_CONDUCT.md) and the [security policy](SECURITY.md).
- If you are an automated agent or contributor, also read [AGENTS.md](AGENTS.md) and the repository-specific guidance under [docs/agents](docs/agents/issue-tracker.md).

## Reporting issues

- Use the [bug report](https://github.com/heyimteee/glance/issues/new?template=bug_report.yml) and [feature request](https://github.com/heyimteee/glance/issues/new?template=feature_request.yml) templates.
- Search existing issues first.
- Include your macOS version, Mac model/chip, Glance version and reproducible steps. Remove personal data from logs and screenshots before posting.
- Report security vulnerabilities privately as described in [SECURITY.md](SECURITY.md); do not open a public issue.

Issues are triaged with the repository labels. The workflow is documented in [docs/agents/issue-tracker.md](docs/agents/issue-tracker.md) and [docs/agents/triage-labels.md](docs/agents/triage-labels.md).

## Development setup

### Requirements

- macOS 14 Sonoma or later on Apple Silicon for the full app and release checks
- Linux is supported for the pure Rust crates, the docs contract and the gate runner
- Rust `1.100.0` (pinned in `rust-toolchain.toml`) with `rustfmt` and `clippy`
- Xcode Command Line Tools (`xcode-select --install`) for macOS builds

```sh
git clone https://github.com/heyimteee/glance.git
cd glance
```

### Local checks

Run the checks that match the area you changed:

```sh
# Fast logic verdict for the pure crates (format, glance-core tests, notch scenarios)
./scripts/check-logic.sh

# Documentation contract (required on every PR)
./scripts/check-docs.sh

# Pure Rust tests, including the gate runner
cargo test -p glance-core --locked
cargo test -p glance-e2e --test notch_e2e --locked
cargo test -p glance-gate --offline

# Formatting and lint for the pure crates
cargo fmt --all --check
cargo clippy -p glance-core --all-targets --locked -- -D warnings
cargo clippy -p glance-e2e --all-targets --locked -- -D warnings
```

On macOS, run the workspace tests and any hidden-only checks relevant to the change. Keep normal development strictly hidden-only; visit the [CI documentation](docs/ci.md) and the [gate documentation](docs/gates-stage-host.md) for the test tiers. Never run visible, real-cursor or away tests against a console session without explicit user approval and the documented safety flow.

## Making changes

### Branch names and commits

Use focused branches from `main`:

- `feat/<short-name>` — new user-facing capability
- `fix/<short-name>` — bug fix
- `docs/<short-name>` — documentation only
- `test/<short-name>` — tests only
- `chore/<short-name>` — maintenance, tooling or release housekeeping
- `refactor/<short-name>` — behaviour-preserving restructuring

Write commits in the imperative mood and use a concise Conventional Commits-style prefix (`feat:`, `fix:`, `docs:`, `test:`, `chore:`, `refactor:`). Keep unrelated changes in separate commits.

### Change rules

- **Keep changes focused.** Do not mix unrelated refactors with a bug fix or feature.
- **Respect the release contract.** Memory and timing ceilings live in [release.toml](release.toml) and are approved through [ADR 0006](docs/adr/0006-ceilings-policy.md). Do not change a ceiling without an explicit owner decision, an ADR amendment and the matching `release.toml` change in the same pull request.
- **Keep product and verification code separate.** `glance-harness`, `glance-e2e` and `glance-gate` are dev-only tools and must not ship in product binaries. Shipped `glance-app` must not gain test-only environment switches or harness flags (see [ADR 0009](docs/adr/0009-test-hooks-policy.md) and [ADR 0010](docs/adr/0010-harness-architecture.md)).
- **Update docs with behaviour.** Update `CHANGELOG.md` for user-visible changes, `docs/architecture.md` when crate boundaries change, and the relevant ADR/ledger entry when a contract or regression guard changes. Documentation is authoritative; see [ADR 0012](docs/adr/0012-documentation-authority.md).
- **Do not commit generated evidence.** Gate logs, captures and soak output stay outside the checkout (see [docs/evidence.md](docs/evidence.md)).
- **Never include secrets or personal data.** Do not commit credentials, private logs, screenshots containing personal information or local machine paths.

## Pull requests

Open a pull request against `main` using the pull request template. A pull request is ready to merge when:

- CI is green (`docs facts (Linux)` and `fmt, clippy and pure tests (Linux)`).
- The change is reviewed and approved by the code owner in [.github/CODEOWNERS](.github/CODEOWNERS).
- Review conversations are resolved and the branch is up to date with `main`.
- Relevant tests and docs are included, and user-visible changes are noted in [CHANGELOG.md](CHANGELOG.md).
- No generated evidence, secrets or personal data are included.

The `main` branch and release tags are protected by repository rulesets. The repository owner is the only actor with bypass permission; bypass should be reserved for urgent release/maintenance operations.

## Release process

Releases follow [ADR 0008](docs/adr/0008-versioning.md). Release notes and known limitations are recorded in [CHANGELOG.md](CHANGELOG.md). Release artifacts and their SHA-256 checksums are published on the GitHub Releases page. Maintainers should run the documented release checks before tagging and publishing.

## Questions and support

See [SUPPORT.md](SUPPORT.md).
