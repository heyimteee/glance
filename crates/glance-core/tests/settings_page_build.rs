//! The owned, generation-fenced page build: phase order, stale drops and attach completion.

use glance_core::settings_page_build::{PageBuild, PageBuildPhase, PageBuildTurn};

fn work(turn: PageBuildTurn) -> PageBuildPhase {
    match turn {
        PageBuildTurn::Work(phase) => phase,
        other => panic!("expected a work turn, got {other:?}"),
    }
}

// REG-T150-1: see docs/regressions.md
#[test]
fn phases_are_construct_layout_raster_then_commit() {
    let mut build = PageBuild::new(1, 7);
    assert_eq!(work(build.claim(7, false)), PageBuildPhase::Construct);
    assert!(build.finished(PageBuildPhase::Construct));
    assert_eq!(work(build.claim(7, false)), PageBuildPhase::Layout);
    assert!(build.finished(PageBuildPhase::Layout));
    assert_eq!(work(build.claim(7, false)), PageBuildPhase::Raster);
    assert!(build.finished(PageBuildPhase::Raster));
    assert!(build.is_done());
    assert_eq!(build.claim(7, false), PageBuildTurn::Commit);
}

#[test]
fn a_stale_generation_is_dropped_without_advancing() {
    let mut build = PageBuild::new(1, 7);
    assert!(build.finished(PageBuildPhase::Construct));
    assert_eq!(build.phase(), PageBuildPhase::Layout);
    assert_eq!(build.claim(8, false), PageBuildTurn::Drop);
    assert_eq!(build.phase(), PageBuildPhase::Layout);
    assert!(!build.is_done());
}

#[test]
fn a_closing_window_is_dropped() {
    let mut build = PageBuild::new(2, 3);
    assert_eq!(build.claim(3, true), PageBuildTurn::Drop);
    assert_eq!(build.phase(), PageBuildPhase::Construct);
}

#[test]
fn selecting_in_every_unfinished_phase_finishes_the_page() {
    for unfinished in [
        PageBuildPhase::Construct,
        PageBuildPhase::Layout,
        PageBuildPhase::Raster,
    ] {
        let mut build = PageBuild::new(1, 11);
        while build.phase() != unfinished {
            let phase = work(build.claim(11, false));
            assert!(build.finished(phase));
        }
        let owed = build.remaining();
        assert_eq!(
            owed.first(),
            Some(&unfinished),
            "the selected phase is owed"
        );
        assert!(!build.is_done());
        assert_eq!(build.finish(), owed);
        assert!(build.is_done());
        assert!(build.remaining().is_empty());
        assert_eq!(build.claim(11, false), PageBuildTurn::Commit);
    }
}

#[test]
fn close_and_reopen_uses_a_new_generation_and_the_old_build_stays_dead() {
    let mut old = PageBuild::new(1, 20);
    assert!(old.finished(PageBuildPhase::Construct));
    assert_eq!(old.phase(), PageBuildPhase::Layout);
    // Close increments the window generation; the reopened window has generation 21.
    assert_eq!(old.claim(21, false), PageBuildTurn::Drop);
    assert_eq!(old.phase(), PageBuildPhase::Layout);
    let mut new = PageBuild::new(1, 21);
    assert_eq!(work(new.claim(21, false)), PageBuildPhase::Construct);
}

#[test]
fn a_phase_must_match_the_claimed_phase() {
    let mut build = PageBuild::new(0, 1);
    assert!(!build.finished(PageBuildPhase::Layout));
    assert_eq!(build.phase(), PageBuildPhase::Construct);
}

#[test]
fn finishing_a_done_build_returns_nothing() {
    let mut build = PageBuild::new(0, 1);
    assert_eq!(
        build.finish(),
        vec![
            PageBuildPhase::Construct,
            PageBuildPhase::Layout,
            PageBuildPhase::Raster
        ]
    );
    assert!(build.finish().is_empty());
    assert_eq!(build.claim(1, false), PageBuildTurn::Commit);
}

#[test]
fn media_and_memory_panes_split_layout_while_general_uses_one_turn() {
    assert!(!PageBuild::new(0, 1).splits_layout());
    assert!(PageBuild::new(1, 1).splits_layout());
    assert!(PageBuild::new(2, 1).splits_layout());
}
