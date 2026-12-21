<div align="center">
  <img src="./assets/logo.png" alt="Glance" width="136" height="136" />
  <h1>Glance</h1>
  <p><strong>A free, open-source notch app for macOS with an ultra-low memory footprint — a lightweight, Dynamic Island-style home for now playing, calendar, Shelf and AirDrop in the MacBook notch, at 15.9&nbsp;MB idle.</strong></p>
  <p><a href="https://heyimteee.github.io/glance/"><strong>Website</strong></a> &bull; <a href="https://github.com/heyimteee/glance/releases/latest"><strong>Download</strong></a> &bull; <code>brew install --cask heyimteee/tap/glance</code></p>

  <p>
    <a href="https://github.com/heyimteee/glance/releases/latest"><img src="https://img.shields.io/badge/release-v1.3.6-0EA5E9?style=flat-square" alt="Latest release" /></a>
    <a href="https://github.com/heyimteee/glance/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/heyimteee/glance/ci.yml?branch=main&style=flat-square&label=CI" alt="CI status" /></a>
    <img src="https://img.shields.io/badge/macOS-14%2B%20Sonoma%20%7C%20Apple%20Silicon-0A0B0F?style=flat-square&logo=apple&logoColor=white" alt="macOS 14+ Apple Silicon" />
    <img src="https://img.shields.io/badge/Rust-1.100%20%7C%20Edition%202024-0A0B0F?style=flat-square&logo=rust&logoColor=white" alt="Rust 1.100" />
    <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-0A0B0F?style=flat-square" alt="MIT License" /></a>
  </p>

  <p>
    <a href="#overview">Overview</a> &bull;
    <a href="#highlights">Highlights</a> &bull;
    <a href="#memory-at-idle">Memory</a> &bull;
    <a href="#installation">Installation</a> &bull;
    <a href="#usage">Usage</a> &bull;
    <a href="#building-from-source">Building</a> &bull;
    <a href="./docs/README.md">Documentation</a> &bull;
    <a href="./CHANGELOG.md">Changelog</a>
  </p>
</div>

---

## Overview

**Glance** is a lightweight notch app for Mac. It turns the MacBook notch into a calm, always-available, Dynamic Island-style surface for the things you check throughout the day: what is playing, what is next on your calendar, what is on your battery, and what you want to drop onto the Shelf or share over AirDrop.

Glance is a native macOS app written in Rust and built on [Rune](https://github.com/heyimteee/rune), AppKit, Core Animation and Metal. It is designed to be useful at a glance and invisible when you are not looking — no browser runtime, no background analytics, no focus-stealing windows, and a memory footprint measured against a published release contract on every release.

**Current stable release:** [v1.3.6](https://github.com/heyimteee/glance/releases/tag/v1.3.6) — see the [changelog](./CHANGELOG.md) for release notes and known limitations.

<p align="center">
  <img src="./assets/screenshots/now-playing.jpg" alt="Glance expanded from the MacBook notch: now playing from Apple Music next to a week calendar" width="100%" />
</p>
<p align="center">
  <img src="./assets/screenshots/shelf.jpg" alt="Glance Shelf in the notch holding three files, with an AirDrop button" width="100%" />
</p>

## Highlights

- **Dynamic notch and live activities** — a native notch overlay for media playback, battery status, calendar and reminders, with hover expansion and smooth transitions.
- **Music, without the noise** — Apple Music, Spotify, and browser/system media in one playback surface, with accurate elapsed time, artwork, seek controls, and shuffle/repeat state.
- **Shelf and AirDrop** — drag files or images onto the notch, paste text or files with `⌘V`, preview with Quick Look, multi-select with `⌘`/`⇧`, and share directly through AirDrop or other macOS sharing services.
- **Calendar that stays current** — a week strip and scrollable day schedule powered by EventKit, updating immediately when access is granted or events change.
- **Native Settings** — a fast, non-activating AppKit Settings window for notch behavior, media sources, layout, diagnostics and on-demand memory telemetry.
- **Quiet by design** — opening Settings or hovering the notch never steals keyboard focus; Glance requires no Accessibility or Camera permission.
- **Privacy first** — local-first data, no analytics or telemetry collection, redacted structured diagnostic logs, and optional media/Calendar access requested only when needed.
- **Measured releases** — every release is checked against the approved memory and timing contract in [release.toml](./release.toml) and [ADR 0006](./docs/adr/0006-ceilings-policy.md).

## Memory at idle

Glance is built to stay out of the way, including in memory. On the same MacBook, measured the same way, Glance used **15.9 MB at idle — 4.2× to 11× less** than other popular notch apps:

| Notch app | Version | Main app | Helpers | **Total at idle** | vs Glance |
| :--- | :--- | ---: | ---: | ---: | ---: |
| **Glance** | 1.3.6 | 15.9 MB | none | **15.9 MB** | 1× |
| Boring Notch | 2.7.3 | 52.3 MB | 14.4 MB | **66.6 MB** | 4.2× |
| Alcove | 1.7.11 | 75.3 MB | 3.8 MB | **79.0 MB** | 5.0× |
| Atoll | 3.1.0 | 163.0 MB | 12.4 MB | **175.4 MB** | 11.0× |

Physical footprint from `footprint -f bytes`, app plus helper processes, median of 3 samples after 90 seconds idle, one app at a time on one MacBook (macOS 27.2.1, 20 December 2026). With the notch expanded and its optional media helper running, Glance measured 33.9 MB. Full method and limits: [docs/benchmarks/notch-app-idle-memory.md](./docs/benchmarks/notch-app-idle-memory.md).

<p align="center">
  <img src="./assets/screenshots/memory-benchmark.jpg" alt="Bar chart: idle memory of Atoll 175.4 MB, Alcove 79.0 MB, Boring Notch 66.6 MB and Glance 15.9 MB" width="100%" />
</p>

## Installation

### Requirements

- macOS 14 Sonoma or later
- Apple Silicon Mac (arm64)
- Optional: Calendar and Reminders access for the Calendar feature

### Install with Homebrew (recommended)

```sh
brew tap heyimteee/tap
brew install --cask glance
```

Or install directly:

```sh
brew install --cask heyimteee/tap/glance
```

Upgrade or remove:

```sh
brew upgrade --cask glance
brew uninstall --cask glance
brew uninstall --zap --cask glance   # also remove local config, Shelf, cache and logs
```

### Manual installation

1. Download the latest **`Glance-v1.3.6-arm64.dmg`** from [GitHub Releases](https://github.com/heyimteee/glance/releases/latest).
2. Verify the SHA-256 checksum published on the release page (optional):

   ```sh
   shasum -a 256 ~/Downloads/Glance-v1.3.6-arm64.dmg
   ```

3. Open the DMG and drag **Glance.app** into **Applications**.
4. Launch Glance from Applications.

> **Signing note:** Glance is ad-hoc signed and not notarized (see [ADR 0007](./docs/adr/0007-ad-hoc-signing.md)). On first launch, macOS may ask you to confirm opening the app in **System Settings → Privacy & Security**. After updating, macOS may ask for Calendar access once more.

See [docs/homebrew.md](./docs/homebrew.md) for the Homebrew tap details.

## Usage

| Action | How |
| :--- | :--- |
| Open the notch | Hover over the top edge of the display near the notch, or hover the compact pill while media is active. |
| Open Settings | Click the Glance status item and choose **Settings…**, or press `⌘,` while the status menu is open. |
| Media controls | Expand the notch while music is playing to view artwork, seek, and playback controls. |
| Shelf | Drag files or images onto the notch, or hover-expand the notch and press `⌘V` to paste. |
| Quick Look | Select a Shelf item and press `Space`; use `⌘C` to copy selected items and `⌫`/`⌦` to remove them. |
| Browse the calendar | Expand the notch and use the week arrows or **Today** button. Grant Calendar/Reminders access when prompted. |

Glance lives in the menu bar and does not add a Dock icon. All settings are available from the status menu.

## Privacy and security

- Glance does not collect analytics or send usage telemetry.
- Glance does not require Accessibility or Camera permissions.
- Calendar and Reminders access is requested on demand and can be changed at any time in **System Settings → Privacy & Security**.
- Browser and system media support uses a bundled MediaRemote helper that runs only while non-system browser/system audio is playing and exits after an idle grace period.
- Diagnostics are written locally to a private, bounded, redacted log under `~/Library/Application Support/Glance/Logs/` (see [ADR 0011](./docs/adr/0011-diagnostic-log.md)).
- Binaries are ad-hoc signed; the release artifact and its checksum are published for verification.

Please report security vulnerabilities privately through GitHub Security Advisories — see [SECURITY.md](./SECURITY.md).

## Architecture

Glance is a **nine-crate** Rust workspace (edition 2024, Rust 1.100), split into a lean product surface and dev-only verification tools:

- `glance-design`, `glance-core`, `glance-macos`, `glance-ui`, `glance-ui-native` and `glance-app` build the product.
- `glance-harness`, `glance-e2e` and `glance-gate` are dev-only test and certification tools and do not ship in product binaries.

The UI layer is built on [Rune](https://github.com/heyimteee/rune) (`github.com/heyimteee/rune`), with native AppKit and Core Animation surfaces for Settings and the notch. See [docs/architecture.md](./docs/architecture.md) for the crate map, dependency direction and Rune pin.

## Building from source

### Prerequisites

- macOS 14 Sonoma or later (Apple Silicon recommended)
- Xcode Command Line Tools (`xcode-select --install`)
- Rust `1.100.0` (pinned in `rust-toolchain.toml`)

### Build and package

```sh
git clone https://github.com/heyimteee/glance.git
cd glance

# Fast Linux/macOS logic verdict for the pure crates
./scripts/check-logic.sh

# Build the app bundle (dev bundle by default)
./scripts/bundle-macos.sh

# Build the ad-hoc signed app and Glance-v1.3.6-arm64.dmg installer
./scripts/package-dmg.sh
```

For the full workspace on macOS, run `cargo test --workspace`. On Linux, the pure crates and docs contract can be checked with `cargo test -p glance-core`, `cargo test -p glance-e2e --test notch_e2e`, `cargo test -p glance-gate`, and `./scripts/check-docs.sh`.

See [CONTRIBUTING.md](./CONTRIBUTING.md) for development workflow, testing requirements and pull request expectations.

## Quality and verification

- **CI** runs the documentation contract and pure Rust tests on every pull request and push to `main` (see [docs/ci.md](./docs/ci.md)).
- **Release contract** — approved memory and timing limits live in [release.toml](./release.toml); [ADR 0006](./docs/adr/0006-ceilings-policy.md) records the approval and policy.
- **Regression ledger** — every known regression is tracked with its guard and red proof in [docs/regressions.md](./docs/regressions.md).
- **Evidence** — generated gate logs, captures and soak output stay outside the checkout; see [docs/evidence.md](./docs/evidence.md).
- **Hidden Mac certification** — see [docs/gates-stage-host.md](./docs/gates-stage-host.md) and the gate documentation in [docs/README.md](./docs/README.md).

## Documentation

| Document | What it covers |
| :--- | :--- |
| [Documentation index](./docs/README.md) | Complete map of project, architecture, verification and release docs |
| [Architecture](./docs/architecture.md) | Crate responsibilities, dependency direction and Rune pin |
| [Architecture Decision Records](./docs/adr/README.md) | Decisions that constrain the code, release process and repository contracts |
| [Changelog](./CHANGELOG.md) | Release notes, certified records and known limitations |
| [Homebrew](./docs/homebrew.md) | Homebrew tap installation, upgrade and removal |
| [Contributing](./CONTRIBUTING.md) | Development setup, testing, pull request workflow and review rules |
| [Support](./SUPPORT.md) | Where to get help and how to report problems |
| [Security policy](./SECURITY.md) | Private vulnerability reporting and supported versions |
| [Code of Conduct](./CODE_OF_CONDUCT.md) | Community expectations and enforcement |
| [Glossary](./GLOSSARY.md) | Shared vocabulary for issues, code, tests and docs |
| [CI](./docs/ci.md) | What CI checks and what requires macOS |
| [Regression ledger](./docs/regressions.md) | Known bugs mapped to guards and evidence |
| [Repository governance](./docs/repository-governance.md) | Rulesets, required checks, code owner policy and contribution guardrails |

## Contributing

Contributions are welcome. Please read [CONTRIBUTING.md](./CONTRIBUTING.md) before opening an issue or pull request, follow the [Code of Conduct](./CODE_OF_CONDUCT.md), and use the issue templates. Security reports should follow [SECURITY.md](./SECURITY.md).

## License

Glance is released under the [MIT License](./LICENSE). Third-party components and their licenses are listed in [THIRD_PARTY_LICENSES.md](./THIRD_PARTY_LICENSES.md).

## Acknowledgements

- [Rune](https://github.com/heyimteee/rune) — native GPU-rendered Rust UI framework, Metal backend and `procwatch` tooling.
- [Boring Notch](https://github.com/TheBoredTeam/boring.notch) — UX inspiration and baseline reference for notch interaction patterns.
- **MediaRemoteAdapter** — the bundled MediaRemote adapter by Jonas van den Berg and contributors (BSD-3-Clause; see [vendor/mediaremote-adapter/README.md](./vendor/mediaremote-adapter/README.md) and [THIRD_PARTY_LICENSES.md](./THIRD_PARTY_LICENSES.md)).

---

<div align="center">
  <sub>Made for macOS. Quiet by design.</sub>
</div>
