//! Launch lazy-GPU policy (#120): a normal dormant launch defers GPU creation so no
//! Metal device exists until the first prewarm/reveal, while an immediate visible
//! scene (headless tooling) stays eager.

use glance_core::platform::launch_lazy_gpu;

// REG-T120-2: without the launch policy, Glance's dormant overlay launch let Rune's
// automatic prewarm make a Metal device beside AppKit startup for a surface that
// draws nothing until hover; conversely, deferring an immediate visible scene would
// leave its first frame device-less. The predicate must split the two launches.
#[test]
fn dormant_launch_defers_gpu_but_immediate_visible_scene_does_not() {
    assert!(
        launch_lazy_gpu(false),
        "normal dormant launch: lazy GPU on (zero Metal device at launch)"
    );
    assert!(
        !launch_lazy_gpu(true),
        "immediate visible scene: lazy GPU off (prewarm on demand at launch)"
    );
}
