# Glance Documentation

This index maps the project's documentation. Start with the [README](../README.md) for installation and usage, and use the sections below to go deeper.

## Project and community

| Document | Purpose |
| :--- | :--- |
| [README](../README.md) | Product overview, installation, usage, privacy, architecture summary and build instructions |
| [Contributing](../CONTRIBUTING.md) | Development setup, local checks, change rules, pull request process and release workflow |
| [Support](../SUPPORT.md) | Where to get help and how to report problems |
| [Security Policy](../SECURITY.md) | Supported versions and private vulnerability reporting |
| [Code of Conduct](../CODE_OF_CONDUCT.md) | Community standards and enforcement |
| [Changelog](../CHANGELOG.md) | Release notes, certified release records and known limitations |
| [Homebrew Installation](homebrew.md) | Installing, upgrading and removing Glance with Homebrew |
| [Notch App Idle Memory](benchmarks/notch-app-idle-memory.md) | Same-method idle memory comparison of Glance, Boring Notch, Alcove and Atoll |
| [Glossary](../GLOSSARY.md) | Shared vocabulary for issues, ADRs, code, tests and documentation |
| [License](../LICENSE) | Project license (MIT) |
| [Third-Party Licenses](../THIRD_PARTY_LICENSES.md) | Vendored and third-party component licenses |
| [Agent Instructions](../AGENTS.md) | Repository instructions for automated contributors |

## Architecture and design

| Document | Purpose |
| :--- | :--- |
| [Architecture](architecture.md) | Current crate map, dependency direction, Rune pin, release profile and documentation sources |
| [Architecture Decision Records](adr/README.md) | Index of every accepted decision and its status |
| [Native UI Foundation Comparison](design/native-ui-foundation-comparison.md) | Design comparison behind ADR 0015 |
| [Rune](https://github.com/heyimteee/rune) | Upstream UI, rendering and process-telemetry framework |

## Development and verification

| Document | Purpose |
| :--- | :--- |
| [CI](ci.md) | What GitHub Actions checks, how to run the same checks locally, and what requires macOS |
| [Glance Dev Check](glance-dev-check.md) | Five-minute development sanity check |
| [Regression Ledger](regressions.md) | Known bugs mapped to guards and red-proof status |
| [Pending Regression Guards](regression-guards-pending.md) | Source-text guards awaiting behavioural replacements |
| [Evidence](evidence.md) | Where generated gate logs, captures and soak output live |
| [Gates: Old vs New](gates-old-vs-new.md) | Executable comparison between the legacy and unified gates |
| [Gates Parity Map](gates-parity-map.md) | Check-by-check mapping of legacy gate checks to `glance-gate` |
| [Gate Rehearsal](gates-rehearsal.md) | Rehearsing a release path without using the Mac |
| [Gate on a Stage Host](gates-stage-host.md) | Hidden, visible and real-cursor tiers on the Stage Host |
| [Stage Inputs and Proof Key](gates-stage-inputs.md) | Inputs bound into a proof and how to reproduce them |
| [User Active During a Hidden Run](gates-user-active.md) | Detection and handling when the user is active |
| [Phase 3 Harness Env Inventory](phase3-harness-env-inventory.md) | Harness and `GLANCE_*` environment inventory |
| [Red Proofs](red-proof/README.md) | Small negative-control proofs kept in the repository |
| [Domain Guidance](agents/domain.md) | Domain-document conventions |
| [Issue Tracker](agents/issue-tracker.md) | GitHub issue, label and triage workflow |
| [Mac-Safe Tests](agents/mac-safe-tests.md) | Safe test practices on macOS |
| [Rust Artifacts](agents/rust-artifacts.md) | Rust build artifact hygiene and pruning |
| [Triage Labels](agents/triage-labels.md) | Repository triage label vocabulary |

## Performance, release and history

| Document | Purpose |
| :--- | :--- |
| [Release Ceilings](../release.toml) | Authoritative approved memory and timing limits |
| [ADR 0006 — Ceilings Policy](adr/0006-ceilings-policy.md) | Approval and policy for the release ceilings |
| [ADR 0007 — Ad-Hoc Signing](adr/0007-ad-hoc-signing.md) | Accepted distribution and signing posture |
| [ADR 0008 — Versioning](adr/0008-versioning.md) | Versioning and release sequence |
| [Settings Redesign Status](settings-redesign-status.md) | Historical status, measurements and residuals for the Settings redesign |
| [Settings Clipping Root Cause](settings-clipping-root-cause.md) | Historical root-cause analysis for the Settings clipping issue |
| [v1.3.3 Performance Residuals](v133-perf-residuals.md) | Historical performance residuals |
| [v1.3.3 Settings Padding](v133-settings-padding.md) | Historical padding regression notes |
| [v1 Plan (frozen)](history/v1-plan.md) | Frozen historical v1 plan and release deltas |
| [December 2026 Audit (frozen)](audit/2026-12/README.md) | Frozen audit evidence for the audited commit |

## Repository and contribution templates

| Artifact | Purpose |
| :--- | :--- |
| [Repository Governance](repository-governance.md) | Active rulesets, bypass policy, required checks and contribution guardrails |
| [Code Owners](../.github/CODEOWNERS) | Default review ownership for the repository |
| [Pull Request Template](../.github/PULL_REQUEST_TEMPLATE.md) | Required summary, verification and checklist sections |
| [Issue Template Configuration](../.github/ISSUE_TEMPLATE/config.yml) | Issue entry points and private security link |
| [Bug Report Template](../.github/ISSUE_TEMPLATE/bug_report.yml) | Structured reproduction and environment details |
| [Feature Request Template](../.github/ISSUE_TEMPLATE/feature_request.yml) | Problem-first feature proposal form |
| [CI Workflow](../.github/workflows/ci.yml) | Linux CI for documentation and pure Rust checks |
