# Repository Governance and Protections

This document records the GitHub repository settings and contribution guardrails for Glance.

## Default branch

- **Default branch:** `main`
- **Repository visibility:** public
- **Code owners:** [`.github/CODEOWNERS`](../.github/CODEOWNERS) assigns every path to `@heyimteee`.

## Ruleset: Protect main

Target: `refs/heads/main` — enforcement **Active**

Rules:

- Prevent branch deletion.
- Block force pushes (`non_fast_forward`).
- Require a pull request before merging:
  - 1 approving review
  - code owner review required
  - dismiss stale reviews on push
  - require approval of the latest push
  - require all review conversations to be resolved
  - allowed merge methods: merge, squash, rebase
- Require status checks to pass before merging:
  - `docs facts (Linux)` (GitHub Actions)
  - `fmt, clippy and pure tests (Linux)` (GitHub Actions)
  - require branches to be up to date with `main` before merging

Bypass:

- Only the repository owner `@heyimteee` (GitHub user ID `121044617`), mode **Always**.

Bypass is reserved for urgent release or repository-maintenance operations. Normal changes should go through a pull request with green CI and code owner review.

## Ruleset: Protect release tags

Target: `refs/tags/v*` — enforcement **Active**

Rules:

- Prevent tag deletion.
- Block force updates (`non_fast_forward`).
- Block updates to existing release tags (`update`).

Bypass:

- Only the repository owner `@heyimteee` (GitHub user ID `121044617`), mode **Always**.

## Documentation and contribution artifacts

| Artifact | Location |
| :--- | :--- |
| Code owners | [`.github/CODEOWNERS`](../.github/CODEOWNERS) |
| Pull request template | [`.github/PULL_REQUEST_TEMPLATE.md`](../.github/PULL_REQUEST_TEMPLATE.md) |
| Issue templates and configuration | [`.github/ISSUE_TEMPLATE/`](../.github/ISSUE_TEMPLATE/config.yml) |
| Contributing guide | [`CONTRIBUTING.md`](../CONTRIBUTING.md) |
| Support guide | [`SUPPORT.md`](../SUPPORT.md) |
| Security policy | [`SECURITY.md`](../SECURITY.md) |
| Code of Conduct | [`CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md) |
| License | [`LICENSE`](../LICENSE) |
| Documentation index | [`docs/README.md`](README.md) |
| CI workflow | [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) |

Only the repository owner can change rulesets in **Settings → Rules → Rulesets**.
