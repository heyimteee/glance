//! Shared helpers for the randomised state-machine walks.
//!
//! Each walk is deterministic for a given seed: the same seed draws the same event sequence on
//! every run and every machine. CI runs every walk over [`CI_WALK_SEEDS`] plus the seed the walk
//! was originally written with, so a regression that only appears under a different draw order
//! still fails the build.
//!
//! To reproduce or widen a local sweep, set `GLANCE_WALK_SEEDS` to a comma- or space-separated
//! list of seeds (decimal or `0x` hex). It replaces the fixed set, so a single failing seed can
//! be replayed alone: `GLANCE_WALK_SEEDS=0x5EED_CAFE_1234_ABCD cargo test -p glance-core`.
//!
//! This module is compiled into each test binary that declares it, so items used by only some
//! walks look dead to the others.
#![allow(dead_code)]

use glance_core::effect::Attempt;
use glance_core::platform::{FakePlatform, PlatformEvent, TimerKind};

/// Seeds every walk runs in addition to the seed it was written with (see [`walk_seeds`]).
///
/// The set is small on purpose: the walks are cheap, but CI is the backstop, not the explorer.
/// Extend it here when a bug is found under a new seed. `0xf` is kept because it caught the
/// synthetic timer injection leaving the platform holding a deadline the machine had consumed;
/// it guards that rule.
pub const CI_WALK_SEEDS: &[u64] = &[
    0x0000_0000_0000_0001,
    0x0000_0000_0000_000F,
    0xDEAD_BEEF_CAFE_F00D,
    0x1234_5678_9ABC_DEF0,
    0xA5A5_5A5A_C3C3_3C3C,
];

/// The seeds a walk should run: `original` first, then [`CI_WALK_SEEDS`], unless
/// `GLANCE_WALK_SEEDS` overrides the set.
#[must_use]
pub fn walk_seeds(original: u64) -> Vec<u64> {
    let Some(raw) = std::env::var_os("GLANCE_WALK_SEEDS") else {
        return std::iter::once(original)
            .chain(CI_WALK_SEEDS.iter().copied())
            .collect();
    };
    let raw = raw.to_string_lossy();
    let seeds: Vec<u64> = raw
        .split([',', ' '])
        .filter(|part| !part.trim().is_empty())
        .map(|part| {
            let part = part.trim();
            let parsed = match part.strip_prefix("0x") {
                Some(hex) => u64::from_str_radix(hex, 16),
                None => part.parse(),
            };
            parsed.unwrap_or_else(|_| panic!("GLANCE_WALK_SEEDS: `{part}` is not a u64"))
        })
        .collect();
    assert!(
        !seeds.is_empty(),
        "GLANCE_WALK_SEEDS is set but contains no seeds"
    );
    seeds
}

/// A `TimerFired` for `kind` that cannot be the attempt the platform is holding.
///
/// A real firing removes the platform's timer before the event is delivered, so injecting the
/// live attempt through this door would leave the platform holding a deadline the machine has
/// already consumed — a state no production platform can produce. Stale attempts (an older,
/// fenced window) are what the machine must ignore, and those are what this builds.
#[must_use]
pub fn stale_timer_event(
    platform: &FakePlatform,
    kind: TimerKind,
    candidate: u32,
) -> PlatformEvent {
    let armed = platform.pending_timer(kind).map(|(attempt, _)| attempt);
    let attempt = Attempt(candidate);
    let attempt = if Some(attempt) == armed {
        Attempt(attempt.0.wrapping_add(1))
    } else {
        attempt
    };
    PlatformEvent::TimerFired { kind, attempt }
}

/// Runs `walk` once per seed from [`walk_seeds`], naming the failing seed in the panic.
///
/// A seeded walk is only useful if a failure tells you which draw order reproduced it.
pub fn for_each_seed(original: u64, walk: impl Fn(u64)) {
    for seed in walk_seeds(original) {
        if let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| walk(seed)))
        {
            let detail = payload
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| payload.downcast_ref::<&str>().copied())
                .unwrap_or("<panic payload is not a string>");
            panic!("walk failed for seed {seed:#018x}: {detail}");
        }
    }
}
