#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::Mutex;

use glance_core::calendar::{
    CalendarAuthStatus, CalendarColor, CalendarDaySnapshot, CalendarItem, CalendarItemKind,
};
use glance_core::config::{AppConfig, ConfigLoadStatus, ConfigStore};
use glance_core::display::{DisplayGeometry, NotchDimensions, NotchGeometry};
use glance_core::machine::{NotchConfig, NotchMachine, NotchPhase};
#[cfg(target_os = "macos")]
use glance_core::platform::PlatformEvent;
use glance_core::platform::{PlatformCommand, SettingsTab};
use glance_ui::notch_shell::{self, NotchShellState};
use rune::{
    Align, App, AppHandle, AppSpec, DisplayTarget, GpuBackend, KeyPolicy, NativeDisplayId,
    OverlayHandle, OverlayInput, OverlayLevel, OverlayOptions, OverlayPlacement, OverlaySpec,
    RunOptions, ScreenEdge, Tx, WindowOptions, WindowSpec,
};

#[cfg(target_os = "macos")]
type CalendarSlot = Arc<Mutex<Option<glance_macos::calendar::LazyEventKitAdapter>>>;

#[cfg(target_os = "macos")]
thread_local! {
    static DISPLAY_OBSERVER: RefCell<Option<glance_macos::display::DisplayObserver>> =
        const { RefCell::new(None) };
    static STATUS_ITEM: RefCell<Option<glance_macos::tray::StatusItemController>> =
        const { RefCell::new(None) };
    static CALENDAR_ADAPTER: RefCell<Option<CalendarSlot>> =
        const { RefCell::new(None) };
}

// Deterministic scene timestamp: 2026-11-24 10:15:00 UTC.
const SCENE_DAY_START_UTC: i64 = 1_795_478_400;
const SCENE_NOW_UTC: i64 = SCENE_DAY_START_UTC + 10 * 3_600 + 15 * 60;

fn sample_calendar_scene_snapshot() -> CalendarDaySnapshot {
    CalendarDaySnapshot::from_epoch_and_offset(
        SCENE_NOW_UTC,
        0,
        vec![
            CalendarItem {
                id: "ev-standup".into(),
                calendar_id: "cal-work".into(),
                title: "Engineering Standup".into(),
                color: CalendarColor::DEFAULT_BLUE,
                start_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 10 * 3_600 + 30 * 60,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "ev-design".into(),
                calendar_id: "cal-design".into(),
                title: "Notch Motion Review".into(),
                color: CalendarColor::DEFAULT_PURPLE,
                start_epoch_secs: SCENE_DAY_START_UTC + 11 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 12 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
            CalendarItem {
                id: "rem-pr".into(),
                calendar_id: "rem-work".into(),
                title: "Ship EventKit Calendar PR".into(),
                color: CalendarColor::DEFAULT_ORANGE,
                start_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 14 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Reminder { completed: false },
            },
            CalendarItem {
                id: "ev-late".into(),
                calendar_id: "cal-work".into(),
                title: "Release Readiness Sync".into(),
                color: CalendarColor::DEFAULT_GREEN,
                start_epoch_secs: SCENE_DAY_START_UTC + 16 * 3_600,
                end_epoch_secs: SCENE_DAY_START_UTC + 17 * 3_600,
                is_all_day: false,
                kind: CalendarItemKind::Event,
            },
        ],
    )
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
            ("expanded-calendar", |s| {
                s.set_scene_phase(NotchPhase::Expanded);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(sample_calendar_scene_snapshot()),
                    SCENE_NOW_UTC,
                );
            }),
            ("expanded-calendar-request", |s| {
                s.set_scene_phase(NotchPhase::Expanded);
                s.set_calendar_scene(CalendarAuthStatus::NotDetermined, None, SCENE_NOW_UTC);
            }),
            ("expanded-calendar-denied", |s| {
                s.set_scene_phase(NotchPhase::Expanded);
                s.set_calendar_scene(CalendarAuthStatus::Denied, None, SCENE_NOW_UTC);
            }),
            ("expanded-calendar-empty", |s| {
                s.set_scene_phase(NotchPhase::Expanded);
                s.set_calendar_scene(
                    CalendarAuthStatus::Authorized,
                    Some(CalendarDaySnapshot::from_epoch_and_offset(
                        SCENE_NOW_UTC,
                        0,
                        Vec::new(),
                    )),
                    SCENE_NOW_UTC,
                );
            }),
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

fn load_runtime_config() -> (Option<Arc<ConfigStore>>, AppConfig) {
    match ConfigStore::default_location() {
        Ok(store) => {
            let loaded = store.load_or_default();
            if let ConfigLoadStatus::RecoveredFromCorrupt { reason } = loaded.status {
                eprintln!(
                    "glance: recovered default config after invalid {}: {reason}",
                    store.path().display()
                );
            }
            (Some(Arc::new(store)), loaded.config)
        }
        Err(err) => {
            eprintln!("glance: using default config (persistence disabled): {err}");
            (None, AppConfig::default())
        }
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

fn handle_open_settings(tab: SettingsTab) {
    // Lazy Settings window lands in #11; keep this hook zero-cost until invoked.
    eprintln!("glance: settings requested ({tab:?})");
}

fn wire_overlay_command_sink(
    overlay: &OverlayHandle<NotchShellState>,
    app_handle: AppHandle<NotchShellState>,
    config_store: Option<Arc<ConfigStore>>,
    initial_displays: Vec<DisplayGeometry>,
) {
    let cmd_overlay = overlay.clone();
    #[cfg(target_os = "macos")]
    let calendar_slot: CalendarSlot = Arc::new(Mutex::new(None));
    #[cfg(target_os = "macos")]
    {
        let quit_slot = Arc::clone(&calendar_slot);
        CALENDAR_ADAPTER.with(|slot| {
            *slot.borrow_mut() = Some(quit_slot);
        });
    }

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
        PlatformCommand::InitCalendar => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| adapter.init());
        }
        PlatformCommand::RequestCalendarAccess => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| {
                adapter.request_access();
            });
        }
        PlatformCommand::RefreshCalendar => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| adapter.refresh());
        }
        PlatformCommand::SetReminderCompleted { id, completed } => {
            #[cfg(target_os = "macos")]
            with_lazy_calendar(&calendar_slot, &cmd_overlay, |adapter| {
                adapter.set_reminder_completed(id, completed);
            });
            #[cfg(not(target_os = "macos"))]
            let _ = (id, completed);
        }
        PlatformCommand::ShutdownCalendar =>
        {
            #[cfg(target_os = "macos")]
            if let Ok(mut guard) = calendar_slot.lock() {
                let _ = guard.take();
            }
        }
        PlatformCommand::SetExcludeFromCapture { excluded } => {
            cmd_overlay.set_exclude_from_capture(excluded);
            #[cfg(target_os = "macos")]
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_exclude_from_capture(excluded);
                }
            });
        }
        PlatformCommand::SetMenuBarIconVisible { visible } => {
            #[cfg(target_os = "macos")]
            STATUS_ITEM.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut()
                    && let Some(tray) = guard.as_mut()
                {
                    tray.set_visible(visible);
                }
            });
            #[cfg(not(target_os = "macos"))]
            let _ = visible;
        }
        PlatformCommand::SaveConfig(cfg) => {
            if let Some(store) = &config_store
                && let Err(err) = store.save(&cfg)
            {
                eprintln!("glance: failed to save config: {err}");
            }
        }
        PlatformCommand::OpenSettings { tab } => {
            handle_open_settings(tab);
        }
        PlatformCommand::QuitApp => {
            app_handle.quit();
        }
        PlatformCommand::ScheduleTimer { .. } | PlatformCommand::CancelTimer { .. } => {}
    });

    overlay.update(move |state, tx| {
        state.set_command_sink(sink);
        let _ = state.set_displays(initial_displays, tx);
    });
}

#[cfg(target_os = "macos")]
fn with_lazy_calendar(
    slot: &CalendarSlot,
    overlay: &OverlayHandle<NotchShellState>,
    f: impl FnOnce(&mut glance_macos::calendar::LazyEventKitAdapter),
) {
    if let Ok(mut guard) = slot.lock() {
        let adapter = guard.get_or_insert_with(|| {
            let cb_overlay = overlay.clone();
            glance_macos::calendar::LazyEventKitAdapter::new(Arc::new(move |ev: PlatformEvent| {
                cb_overlay.update(move |state, tx| {
                    let _ = state.dispatch(ev, tx);
                });
            }))
        });
        f(adapter);
    }
}

fn on_quit(_state: &mut NotchShellState, _tx: &mut Tx) {
    #[cfg(target_os = "macos")]
    {
        STATUS_ITEM.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        DISPLAY_OBSERVER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut() {
                let _ = guard.take();
            }
        });
        CALENDAR_ADAPTER.with(|slot| {
            if let Ok(mut guard) = slot.try_borrow_mut()
                && let Some(cal_slot) = guard.take()
                && let Ok(mut adapter_guard) = cal_slot.lock()
            {
                let _ = adapter_guard.take();
            }
        });
    }
}

fn attach_native_notch_overlay(app: &mut App<NotchShellState>) {
    let (config_store, initial_config) = load_runtime_config();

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
            exclude_from_capture: initial_config.exclude_from_capture,
            keys: KeyPolicy::OnDemand,
            input: OverlayInput::Regions,
            prewarm: true,
            xwayland_input: false,
        })
        .poll(notch_shell::poll)
        .on_key(notch_shell::on_key);

    #[cfg(target_os = "macos")]
    let tray_config = glance_macos::tray::TrayConfig {
        visible: initial_config.show_menu_bar_icon,
        exclude_from_capture: initial_config.exclude_from_capture,
    };

    let app_handle = app.handle();
    let initial_state = NotchShellState::from_app_config(initial_config, initial_geometry);
    let overlay = app.overlay(configured, initial_state);
    wire_overlay_command_sink(&overlay, app_handle, config_store, initial_displays);

    #[cfg(target_os = "macos")]
    {
        let tray_overlay = overlay.clone();
        if let Some(controller) =
            glance_macos::tray::install_status_item(tray_config, move |action| {
                tray_overlay.update(move |state, tx| {
                    let _ = state.dispatch(PlatformEvent::TrayAction(action), tx);
                });
            })
        {
            STATUS_ITEM.with(|slot| {
                *slot.borrow_mut() = Some(controller);
            });
        }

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
