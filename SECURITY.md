# Security Policy

## Supported versions

Security fixes are applied to the latest stable release line of Glance. Older releases may not receive fixes. Please test against the latest release from the [Releases page](https://github.com/heyimteee/glance/releases/latest) before reporting.

| Version | Supported |
| :--- | :--- |
| v1.3.x | Yes |
| Older versions | No |

## Reporting a vulnerability

Please report security vulnerabilities **privately** using GitHub Security Advisories:

**https://github.com/heyimteee/glance/security/advisories/new**

Do not open a public issue, discussion or pull request for a suspected vulnerability.

Please include as much of the following as you can:

- Affected version and commit, if known
- macOS version, Mac model/chip and installation source
- A clear description of the issue and its impact
- Step-by-step reproduction or proof of concept
- Relevant logs or screenshots with personal data removed

## What to expect

- Reports are acknowledged on a best-effort basis, normally within 5 business days.
- We will investigate, confirm impact, and coordinate a fix and disclosure timeline with you.
- Please give us reasonable time to release a fix before publicly disclosing the issue.
- We will credit reporters in release notes if requested and appropriate.

## Scope

In scope:

- Glance desktop application and release artifacts
- Repository scripts, build and packaging tooling
- The dev-only harness and Gate tooling

Out of scope:

- Issues in third-party dependencies or vendored components; please report those upstream and notify us as well
- Ad-hoc code signing and lack of notarization, which is an accepted, documented distribution posture ([ADR 0007](docs/adr/0007-ad-hoc-signing.md))
- Social engineering or physical access attacks
- Denial-of-service attacks requiring local administrative access
