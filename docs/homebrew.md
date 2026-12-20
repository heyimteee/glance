# Homebrew Installation

Glance is distributed through the [heyimteee/tap](https://github.com/heyimteee/homebrew-tap) Homebrew tap as the `glance` cask.

## Install

```sh
brew tap heyimteee/tap
brew install --cask glance
```

Or install directly without tapping first:

```sh
brew install --cask heyimteee/tap/glance
```

Homebrew moves `Glance.app` into `/Applications`.

## Requirements

- macOS 14 Sonoma or later
- Apple Silicon (arm64)

## Upgrade and uninstall

```sh
brew upgrade --cask glance
brew uninstall --cask glance
```

To also remove Glance's local application data (config, Shelf, Drop Cache and logs):

```sh
brew uninstall --zap --cask glance
```

## Signing

Glance is ad-hoc signed and not notarized ([ADR 0007](adr/0007-ad-hoc-signing.md)). On first launch, macOS may ask you to confirm opening the app in **System Settings → Privacy & Security**.

## Cask source

The tap cask lives at [heyimteee/homebrew-tap `Casks/glance.rb`](https://github.com/heyimteee/homebrew-tap/blob/main/Casks/glance.rb).

When publishing a new Glance release, update the cask's `version` and `sha256` from the release's `Glance-v<version>-arm64.dmg.sha256` asset. The download URL is derived from `version`.
