#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::Arc;

use glance_core::display::{DisplayGeometry, NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase};
use glance_core::platform::PlatformCommand;
use glance_ui::notch_shell::{self, NotchShellState};
use rune::{
    Align, App, AppSpec, DisplayTarget, GpuBackend, KeyPolicy, NativeDisplayId, OverlayHandle,
    OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec, RunOptions,
    ScreenEdge, Tx, WindowOptions, WindowSpec,
};

#[cfg(target_os = "macos")]
thread_local! {
    static DISPLAY_OBSERVER: RefCell<Option<glance_macos::display::DisplayObserver>> =
        const { RefCell::new(None) };
}

fn notch_app_spec() -> AppSpec<NotchShellState> {
    AppSpec {
        title: "Glance",
        size: NotchDimensions::overlay_canvas_size(),
        min_size: Some((0.0, 0.0)),
        init: || NotchShellState::new(NotchConfig::default(), NotchGeometry::macbook_pro_default()),
        view: notch_shell::view,
        scenes: &[
            ("closed", |s| s.set_scene_phase(NotchPhase::Closed)),
            ("expanded", |s| s.set_scene_phase(NotchPhase::Expanded)),
            ("closed-non-notched", |s| {
                *s.machine_mut() =
                    NotchMachine::with_geometry(NotchConfig::default(), NotchGeometry::fallback());
                s.set_scene_phase(NotchPhase::Closed);
            }),
        ],
        fonts: &[],
        families: (
            "-apple-system, BlinkMacSystemFont, sans-serif",
            "SF Mono, Menlo, monospace",
        ),
        setup: None,
        poll: Some(notch_shell::poll),
        on_key: Some(notch_shell::on_key),
    }
}

fn primary_display_and_geometry(displays: &[DisplayGeometry]) -> (DisplayTarget, NotchGeometry) {
    let primary = displays
        .iter()
        .find(|d| d.is_primary)
        .or_else(|| displays.first());
    let target = primary.map_or(DisplayTarget::Primary, |d| {
        DisplayTarget::Native(NativeDisplayId::MacOS(d.display_id))
    });
    let geometry = primary.map_or_else(NotchGeometry::fallback, NotchGeometry::from_display);
    (target, geometry)
}

fn wire_overlay_command_sink(
    overlay: &OverlayHandle<NotchShellState>,
    initial_displays: Vec<DisplayGeometry>,
) {
    let cmd_overlay = overlay.clone();
    let sink = Arc::new(move |cmd: PlatformCommand| match cmd {
        PlatformCommand::SetOverlayDisplay { display_id } => {
            let target = display_id.map_or(DisplayTarget::Primary, |id| {
                DisplayTarget::Native(NativeDisplayId::MacOS(id))
            });
            cmd_overlay.set_display(target);
        }
        PlatformCommand::ResizeOverlay { width, height } => {
            cmd_overlay.resize((width, height));
        }
        PlatformCommand::RequestOverlayKeys => {
            cmd_overlay.request_keys();
        }
        PlatformCommand::ScheduleTimer { .. } | PlatformCommand::CancelTimer { .. } => {}
    });

    overlay.update(move |state, tx| {
        state.set_command_sink(sink);
        let _ = state.set_displays(initial_displays, tx);
    });
}

fn on_quit(_state: &mut NotchShellState, _tx: &mut Tx) {
    #[cfg(target_os = "macos")]
    DISPLAY_OBSERVER.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
}

fn attach_native_notch_overlay(app: &mut App<NotchShellState>) {
    #[cfg(target_os = "macos")]
    let initial_displays = glance_macos::display::current_displays();
    #[cfg(not(target_os = "macos"))]
    let initial_displays = Vec::new();

    let (display_target, initial_geometry) = primary_display_and_geometry(&initial_displays);

    let mut overlay_spec = OverlaySpec::new(
        "Glance Notch",
        NotchDimensions::overlay_canvas_size(),
        notch_shell::view,
    );
    overlay_spec.edge = ScreenEdge::Top;
    overlay_spec.margin = 0.0;
    overlay_spec.align = Align::Center;
    overlay_spec.inset = 0.0;
    overlay_spec.interactive = true;

    let configured = overlay_spec
        .options(OverlayOptions {
            placement: Some(OverlayPlacement::Edge {
                edge: ScreenEdge::Top,
                margin: 0.0,
                align: Align::Center,
                inset: 0.0,
            }),
            display: display_target,
            follow_pointer: false,
            level: OverlayLevel::AboveOverlays,
            exclude_from_capture: false,
            keys: KeyPolicy::OnDemand,
            input: OverlayInput::Regions,
            prewarm: true,
            xwayland_input: false,
        })
        .poll(notch_shell::poll)
        .on_key(notch_shell::on_key);

    let initial_state = NotchShellState::new(NotchConfig::default(), initial_geometry);
    let overlay = app.overlay(configured, initial_state);
    wire_overlay_command_sink(&overlay, initial_displays);

    #[cfg(target_os = "macos")]
    {
        let observer_overlay = overlay.clone();
        if let Some(observer) =
            glance_macos::display::install_screen_change_observer(move |updated_displays| {
                observer_overlay.update(move |state, tx| {
                    let _ = state.set_displays(updated_displays, tx);
                });
            })
        {
            DISPLAY_OBSERVER.with(|slot| {
                *slot.borrow_mut() = Some(observer);
            });
        }
    }

    overlay.show();
}

fn main() {
    rune::prewarm_gpu();

    let headless = rune::is_headless();
    rune::run_windows_with(RunOptions { accessory: true }, move |_displays| {
        let mut app = App::new(notch_app_spec())
            .accessory()
            .gpu_backend(GpuBackend::Metal)
            .windowless()
            .on_quit(on_quit);

        if !headless {
            attach_native_notch_overlay(&mut app);
        }

        vec![WindowSpec::from_app("notch", app).options(WindowOptions {
            transparent: true,
            borderless: true,
            ..Default::default()
        })]
    });
}
