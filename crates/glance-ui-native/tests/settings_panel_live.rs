//! Live macOS proof for the native Settings panel (#198): non-activating resizable `NSPanel`
//! at 720x620 with a 720x500 minimum, Taffy relayout on resize, two columns from 1142 pt,
//! appearance-change checks and clean teardown. Offscreen by default; set `GLANCE_LIVE_GUI=1`
//! to also exercise the restored frame on-screen.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use glance_core::platform::SettingsTab;
    use glance_core::settings::SettingsModel;
    use glance_core::ui::settings_tree_geometry;
    use glance_design::geometry::Size;
    use glance_design::motion::MotionContext;
    use glance_ui_native::macos::NativeSettingsPanel;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSWindowStyleMask};
    use objc2_foundation::{NSPoint, NSSize};

    let mtm =
        MainThreadMarker::new().expect("settings_panel_live must run on the macOS main thread");
    let _app = NSApplication::sharedApplication(mtm);
    let motion = MotionContext::new(false);
    let mut model = SettingsModel::default();

    let mut panel = NativeSettingsPanel::new(mtm, Size::new(720.0, 620.0), &model, &motion, None)
        .expect("native Settings panel opens");
    // Keep default runs offscreen.
    panel
        .panel()
        .setFrameOrigin(NSPoint::new(-1_000_000.0, -1_000_000.0));

    let style = panel.panel().styleMask();
    assert!(
        style.contains(NSWindowStyleMask::NonactivatingPanel),
        "Settings panel must be a non-activating panel"
    );
    assert!(
        style.contains(NSWindowStyleMask::Resizable),
        "panel is resizable"
    );
    assert!(
        style.contains(NSWindowStyleMask::Closable),
        "panel is closable"
    );
    let min = panel.panel().minSize();
    assert!((min.width - 720.0).abs() < 0.5, "min width {min:?}");
    assert!((min.height - 500.0).abs() < 0.5, "min height {min:?}");
    let content = panel
        .panel()
        .contentView()
        .expect("content view")
        .bounds()
        .size;
    assert!(
        (content.width - 720.0).abs() < 0.5,
        "default width {content:?}"
    );
    assert!(
        (content.height - 620.0).abs() < 0.5,
        "default height {content:?}"
    );
    assert!(
        !panel.panel().isKeyWindow(),
        "panel must not steal key status"
    );

    {
        let host = panel.host();
        assert_eq!(host.viewport(), Size::new(720.0, 620.0));
        assert!(
            host.invariants().is_empty(),
            "build/first-frame invariants: {:?}",
            host.invariants()
        );
        assert_eq!(
            host.last_check_reason(),
            Some(glance_core::ui::SettingsCheckReason::FirstFrame)
        );
        let geometry = settings_tree_geometry(host.last_tree().expect("tree"), false)
            .expect("window geometry");
        let verdict = glance_core::settings_geometry::check(&geometry);
        assert!(
            verdict.is_ok(),
            "default completeness: {}",
            verdict.summary()
        );
        assert!(
            geometry.pages[0].document.height <= geometry.pages[0].clip_height + 0.5,
            "General must fit at 720x620 without scrolling"
        );
    }

    let handles_before = panel.host().handle_count();
    panel.panel().setContentSize(NSSize::new(720.0, 500.0));
    let report = panel.relayout().expect("relayout report");
    assert!(
        report.is_clean(),
        "720x500 relayout: {:?}",
        report.violations
    );
    assert_eq!(panel.host().viewport(), Size::new(720.0, 500.0));
    assert_eq!(
        panel.host().handle_count(),
        handles_before,
        "resize must not recreate handles"
    );

    panel.panel().setContentSize(NSSize::new(1142.0, 620.0));
    let report = panel.relayout().expect("wide relayout report");
    assert!(
        report.is_clean(),
        "1142x620 relayout: {:?}",
        report.violations
    );
    let geometry = settings_tree_geometry(panel.host().last_tree().expect("wide tree"), false)
        .expect("wide geometry");
    let card_xs: Vec<f32> = geometry.pages[0]
        .rows
        .iter()
        .filter(|row| row.id != "settings-general-root-header")
        .map(|row| row.frame.x)
        .collect();
    let min_x = card_xs.iter().copied().fold(f32::INFINITY, f32::min);
    let max_x = card_xs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        max_x - min_x > 200.0,
        "two columns expected at 1142 pt: {card_xs:?}"
    );
    assert!(panel.host().invariants().is_empty());

    let checks_before = panel.host().check_count();
    let report = panel.appearance_changed();
    assert!(
        report.is_clean(),
        "appearance change: {:?}",
        report.violations
    );
    assert_eq!(panel.host().check_count(), checks_before + 1);
    assert_eq!(
        panel.host().last_check_reason(),
        Some(glance_core::ui::SettingsCheckReason::Appearance)
    );

    assert!(model.set_auto_switch_display(false).is_some());
    let report = panel.sync(&model, &motion);
    assert!(report.is_clean(), "model sync: {:?}", report.violations);
    let report = panel.select(SettingsTab::MediaAndCalendar, &model, &motion);
    assert!(report.is_clean(), "media select: {:?}", report.violations);
    assert_eq!(panel.host().active_tab(), SettingsTab::MediaAndCalendar);
    assert!(panel.invariants().is_empty());

    let (handles, live_handles) = panel.teardown();
    assert_eq!(handles, 0);
    assert_eq!(live_handles, 0);

    if std::env::var_os("GLANCE_LIVE_GUI").is_some() {
        let panel = NativeSettingsPanel::open(mtm, &model, &motion, None)
            .expect("native Settings panel opens for the frame restore proof");
        panel.panel().setFrameOrigin(NSPoint::new(120.0, 140.0));
        panel.panel().setContentSize(NSSize::new(720.0, 500.0));
        let (handles, live_handles) = panel.teardown();
        assert_eq!((handles, live_handles), (0, 0));
        let reopened = NativeSettingsPanel::open(mtm, &model, &motion, None)
            .expect("reopened native Settings panel restores its last frame");
        let restored = reopened.panel().frame();
        assert!(
            (restored.origin.x - 120.0).abs() < 1.0,
            "restored x {restored:?}"
        );
        assert!(
            (restored.origin.y - 140.0).abs() < 1.0,
            "restored y {restored:?}"
        );
        assert!(
            (restored.size.width - 720.0).abs() < 1.0,
            "restored width {restored:?}"
        );
        assert!(
            (restored.size.height - 500.0).abs() < 1.0,
            "restored height {restored:?}"
        );
        let _ = reopened.teardown();
    }
}
