//! Zero-polling, event-driven macOS full-screen Space and borderless full-screen window detector.
//!
//! Safety, permission, and memory invariants:
//! - Primary detection resolves `CGSMainConnectionID` and `CGSCopyManagedDisplaySpaces` lazily
//!   at runtime via `dlopen`/`dlsym` (never hard-linking private frameworks) and immediately
//!   wraps returned `CFArrayRef` values in `CFRetained::from_raw` so zero CoreFoundation objects
//!   leak.
//! - Public fallback uses `CGWindowListCopyWindowInfo` strictly reading `kCGWindowLayer`,
//!   `kCGWindowAlpha`, `kCGWindowBounds`, `kCGWindowOwnerPID`, and `kCGWindowOwnerName` —
//!   NEVER `kCGWindowName` — so macOS NEVER requests Screen Recording permission.
//! - Purely event-driven with zero polling timers: observes
//!   `NSWorkspaceActiveSpaceDidChangeNotification` and `NSWorkspaceDidActivateApplicationNotification`
//!   on `NSWorkspace::sharedWorkspace().notificationCenter()` plus
//!   `NSApplicationDidChangeScreenParametersNotification` on `NSNotificationCenter::defaultCenter()`,
//!   unregistering every observer token and closing any `dlopen` handle on `Drop`.

#[cfg(any(target_os = "macos", test))]
use glance_core::diag::{self, Level};
use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};

/// Pure representation of one space dictionary inside `CGSCopyManagedDisplaySpaces`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawSpaceEntry {
    pub managed_space_id: i64,
    /// macOS managed space type (`0` = regular desktop Space, `4` = full-screen Space).
    pub space_type: i64,
    /// `true` when the space dictionary carries a non-null `"TileLayoutManager"` (full-screen / Split View).
    pub has_tile_layout_manager: bool,
    /// Owning app PIDs on this space (primary `"pid"` plus any `"TileSpaces"` secondary PIDs).
    pub pids: Vec<i32>,
}

/// Pure representation of one managed display dictionary from `CGSCopyManagedDisplaySpaces`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawDisplaySpaces {
    /// Persistent display UUID, or `"Main"` when "Displays have separate Spaces" is disabled.
    pub display_identifier: String,
    pub current_space_id: Option<i64>,
    pub spaces: Vec<RawSpaceEntry>,
}

/// Pure representation of one window entry from `CGWindowListCopyWindowInfo`.
///
/// Intentionally omits `kCGWindowName` so the public window-list fallback never triggers
/// macOS Screen Recording TCC prompts.
#[derive(Clone, Debug, PartialEq)]
pub struct RawWindowInfo {
    pub layer: i32,
    pub alpha: f32,
    pub bounds: Rect,
    pub owner_pid: i32,
    pub owner_name: Option<String>,
}

const FULLSCREEN_SPACE_TYPE: i64 = 4;
/// macOS system-chrome overlay layers start here (`WindowManager` = 16/17, `Dock` = 20,
/// `Notification Center` / `Siri` = 23, `MainMenu` = 24, `Status` = 25). Real borderless
/// full-screen apps and games sit at normal/floating app layers (`0..16`).
const SYSTEM_OVERLAY_WINDOW_LAYER: i32 = 16;
const FULLSCREEN_COVERAGE_TOLERANCE_PT: f32 = 2.0;

const EXCLUDED_SYSTEM_WINDOW_OWNERS: &[&str] = &[
    "Dock",
    "Window Server",
    "WindowServer",
    "Wallpaper",
    "Control Center",
    "SystemUIServer",
    "Notification Center",
    "NotificationCenter",
    "WindowManager",
    "Siri",
    "Screenshot",
    "screencaptureui",
    "MenuBarAgent",
    "UniversalControl",
    "Spotlight",
    "ScreenSaverEngine",
    "loginwindow",
];

const EXCLUDED_SYSTEM_BUNDLE_IDS: &[&str] = &[
    "com.apple.notificationcenterui",
    "com.apple.WindowManager",
    "com.apple.Siri",
    "com.apple.dock",
    "com.apple.controlcenter",
    "com.apple.Spotlight",
    "com.apple.screencaptureui",
    "com.apple.systemuiserver",
    "com.apple.loginwindow",
    "com.apple.ScreenSaver.Engine",
    "com.apple.universalcontrol",
];

fn push_unique_bundle_id(out: &mut Vec<String>, candidate: String) {
    if candidate.is_empty() {
        return;
    }
    if !out
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&candidate))
    {
        out.push(candidate);
    }
}

/// Parses raw `CGSCopyManagedDisplaySpaces` dictionaries into per-display full-screen states.
///
/// Maps the `"Main"` display identifier (used when "Displays have separate Spaces" is off)
/// to `primary_display_uuid`, detects full-screen Spaces (`type == 4` or `TileLayoutManager`),
/// and resolves primary + Split View tile PIDs into deduplicated app bundle IDs.
pub fn parse_managed_display_spaces(
    raw: &[RawDisplaySpaces],
    primary_display_uuid: Option<&str>,
    resolve_pid_bundle_id: impl Fn(i32) -> Option<String>,
) -> Vec<DisplayFullscreenState> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let display_uuid = if entry.display_identifier.eq_ignore_ascii_case("Main") {
            match primary_display_uuid.filter(|s| !s.is_empty()) {
                Some(primary) => primary.to_string(),
                None => continue,
            }
        } else if entry.display_identifier.is_empty() {
            continue;
        } else {
            entry.display_identifier.clone()
        };

        let active_space = entry
            .current_space_id
            .and_then(|cur_id| entry.spaces.iter().find(|s| s.managed_space_id == cur_id));

        let is_fullscreen = active_space
            .is_some_and(|s| s.has_tile_layout_manager || s.space_type == FULLSCREEN_SPACE_TYPE);

        let mut app_bundle_ids = Vec::new();
        if is_fullscreen && let Some(space) = active_space {
            for &pid in &space.pids {
                if pid > 0
                    && let Some(bundle_id) = resolve_pid_bundle_id(pid)
                {
                    push_unique_bundle_id(&mut app_bundle_ids, bundle_id);
                }
            }
        }

        out.push(DisplayFullscreenState {
            display_uuid,
            is_fullscreen,
            app_bundle_ids,
        });
    }
    out
}

fn rect_covers_display(window: Rect, display: Rect) -> bool {
    if display.width <= 0.0 || display.height <= 0.0 {
        return false;
    }
    let tol = FULLSCREEN_COVERAGE_TOLERANCE_PT;
    window.x <= display.x + tol
        && window.y <= display.y + tol
        && window.x + window.width >= display.x + display.width - tol
        && window.y + window.height >= display.y + display.height - tol
}

fn is_excluded_system_owner(owner_name: Option<&str>) -> bool {
    let Some(name) = owner_name else {
        return false;
    };
    EXCLUDED_SYSTEM_WINDOW_OWNERS
        .iter()
        .any(|excluded| name.eq_ignore_ascii_case(excluded))
}

fn is_excluded_system_bundle_id(bundle_id: Option<&str>) -> bool {
    let Some(id) = bundle_id else {
        return false;
    };
    EXCLUDED_SYSTEM_BUNDLE_IDS
        .iter()
        .any(|excluded| id.eq_ignore_ascii_case(excluded))
}

/// Pure public fallback detector for borderless/game full-screen windows from
/// `CGWindowListCopyWindowInfo` (excluding Glance's own PID, zero-alpha windows, desktop/system
/// owners and bundle IDs, system-chrome overlays at layer 16+, and regular below-menu-bar
/// maximized windows).
pub fn detect_window_list_fullscreen(
    displays: &[DisplayGeometry],
    windows: &[RawWindowInfo],
    self_pid: i32,
    resolve_pid_bundle_id: impl Fn(i32) -> Option<String>,
) -> Vec<DisplayFullscreenState> {
    let mut out = Vec::with_capacity(displays.len());
    for display in displays {
        let mut is_fullscreen = false;
        let mut app_bundle_ids = Vec::new();

        for win in windows {
            if win.layer < 0 || win.layer >= SYSTEM_OVERLAY_WINDOW_LAYER {
                continue;
            }
            if win.alpha <= 0.0 || win.alpha.is_nan() {
                continue;
            }
            if win.owner_pid <= 0 || win.owner_pid == self_pid {
                continue;
            }
            if is_excluded_system_owner(win.owner_name.as_deref()) {
                continue;
            }
            if !rect_covers_display(win.bounds, display.frame) {
                continue;
            }

            let bundle_id = resolve_pid_bundle_id(win.owner_pid);
            if is_excluded_system_bundle_id(bundle_id.as_deref()) {
                continue;
            }

            is_fullscreen = true;
            if let Some(bundle_id) = bundle_id {
                push_unique_bundle_id(&mut app_bundle_ids, bundle_id);
            }
        }

        out.push(DisplayFullscreenState {
            display_uuid: display.uuid.clone(),
            is_fullscreen,
            app_bundle_ids,
        });
    }
    out
}

/// Merges primary managed-space detection with public window-list borderless full-screen detection.
///
/// Managed-space entries retain their exact Split View tile bundle IDs; window-list fallback
/// promotes displays hosting borderless full-screen windows that do not allocate a macOS Space.
pub fn merge_fullscreen_states(
    mut spaces: Vec<DisplayFullscreenState>,
    windows: Vec<DisplayFullscreenState>,
) -> Vec<DisplayFullscreenState> {
    for win_state in windows {
        if let Some(existing) = spaces
            .iter_mut()
            .find(|s| s.display_uuid.eq_ignore_ascii_case(&win_state.display_uuid))
        {
            if !existing.is_fullscreen && win_state.is_fullscreen {
                existing.is_fullscreen = true;
                for bid in win_state.app_bundle_ids {
                    push_unique_bundle_id(&mut existing.app_bundle_ids, bid);
                }
            } else if existing.is_fullscreen && existing.app_bundle_ids.is_empty() {
                for bid in win_state.app_bundle_ids {
                    push_unique_bundle_id(&mut existing.app_bundle_ids, bid);
                }
            }
        } else {
            spaces.push(win_state);
        }
    }
    spaces
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FullscreenSource {
    None,
    Spaces,
    WindowList,
    SpacesAndWindowList,
}

#[cfg(any(target_os = "macos", test))]
impl FullscreenSource {
    const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Spaces => "spaces",
            Self::WindowList => "window_list",
            Self::SpacesAndWindowList => "spaces+window_list",
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn fullscreen_source_for_display(
    display_uuid: &str,
    space_states: &[DisplayFullscreenState],
    window_states: &[DisplayFullscreenState],
) -> FullscreenSource {
    let from_spaces = space_states
        .iter()
        .any(|s| s.display_uuid.eq_ignore_ascii_case(display_uuid) && s.is_fullscreen);
    let from_window_list = window_states
        .iter()
        .any(|s| s.display_uuid.eq_ignore_ascii_case(display_uuid) && s.is_fullscreen);
    match (from_spaces, from_window_list) {
        (true, true) => FullscreenSource::SpacesAndWindowList,
        (true, false) => FullscreenSource::Spaces,
        (false, true) => FullscreenSource::WindowList,
        (false, false) => FullscreenSource::None,
    }
}

#[cfg(any(target_os = "macos", test))]
fn build_fullscreen_changed_events(
    previous: &[DisplayFullscreenState],
    next: &[DisplayFullscreenState],
    space_states: &[DisplayFullscreenState],
    window_states: &[DisplayFullscreenState],
) -> Vec<diag::Event> {
    let mut events = Vec::new();
    for state in next {
        let prev = previous
            .iter()
            .find(|p| p.display_uuid.eq_ignore_ascii_case(&state.display_uuid));
        if prev == Some(state) {
            continue;
        }
        let source =
            fullscreen_source_for_display(&state.display_uuid, space_states, window_states);
        let apps = if state.app_bundle_ids.is_empty() {
            "none".to_string()
        } else {
            state.app_bundle_ids.join(",")
        };
        events.push(
            diag::event(Level::Info, "fullscreen.changed")
                .field("display_uuid", &state.display_uuid)
                .field("is_fullscreen", state.is_fullscreen)
                .field("source", source.as_str())
                .field("apps", apps),
        );
    }
    for prev in previous {
        let still_present = next
            .iter()
            .any(|s| s.display_uuid.eq_ignore_ascii_case(&prev.display_uuid));
        if !still_present {
            events.push(
                diag::event(Level::Info, "fullscreen.changed")
                    .field("display_uuid", &prev.display_uuid)
                    .field("is_fullscreen", false)
                    .field("source", "removed")
                    .field("apps", "none"),
            );
        }
    }
    events
}

#[cfg(target_os = "macos")]
mod imp {
    use std::cell::RefCell;
    use std::ffi::{CStr, c_char, c_int, c_void};
    use std::ptr::{self, NonNull};
    use std::rc::Rc;

    use block2::RcBlock;
    use glance_core::display::{DisplayFullscreenState, Rect};
    use glance_core::platform::PlatformEvent;
    use objc2::rc::{Retained, autoreleasepool};
    use objc2::runtime::ProtocolObject;
    use objc2::{ClassType, MainThreadMarker, msg_send};
    use objc2_app_kit::{
        NSApplicationDidChangeScreenParametersNotification, NSRunningApplication, NSWorkspace,
        NSWorkspaceActiveSpaceDidChangeNotification, NSWorkspaceDidActivateApplicationNotification,
    };
    use objc2_core_foundation::{
        CFArray, CFDictionary, CFIndex, CFNumber, CFRetained, CFString, CFType, CGRect,
    };
    use objc2_core_graphics::{
        CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
        kCGNullWindowID, kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowOwnerName,
        kCGWindowOwnerPID,
    };
    use objc2_foundation::{
        NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue,
    };

    use super::{
        RawDisplaySpaces, RawSpaceEntry, RawWindowInfo, build_fullscreen_changed_events,
        detect_window_list_fullscreen, merge_fullscreen_states, parse_managed_display_spaces,
    };
    use crate::display::{active_display_uuid, connected_displays};

    const RTLD_LAZY: c_int = 0x1;

    unsafe extern "C" {
        fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    unsafe fn resolve_sym(lib: *mut c_void, name: &CStr) -> Option<*mut c_void> {
        // SAFETY: Caller guarantees `lib` is a valid `dlopen` handle and `name` is NUL-terminated.
        let sym = unsafe { dlsym(lib, name.as_ptr()) };
        if sym.is_null() { None } else { Some(sym) }
    }

    struct SkyLightSpaces {
        lib: *mut c_void,
        main_connection_id: unsafe extern "C" fn() -> c_int,
        copy_managed_display_spaces: unsafe extern "C" fn(c_int) -> Option<NonNull<CFArray>>,
    }

    impl SkyLightSpaces {
        fn open() -> Option<Self> {
            const CANDIDATES: &[&CStr] = &[
                c"/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight",
                c"/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
            ];

            for &path in CANDIDATES {
                // SAFETY: `path` is a static NUL-terminated C string; `dlopen` returns NULL on error.
                let lib = unsafe { dlopen(path.as_ptr(), RTLD_LAZY) };
                if lib.is_null() {
                    continue;
                }
                // SAFETY: `lib` is non-null from `dlopen`; symbols are resolved by exact C names
                // and transmuted only when non-null to their verified macOS SkyLight/CGS ABI.
                let resolved = unsafe {
                    let main_conn = resolve_sym(lib, c"CGSMainConnectionID").map(|p| {
                        std::mem::transmute::<*mut c_void, unsafe extern "C" fn() -> c_int>(p)
                    });
                    let copy_spaces = resolve_sym(lib, c"CGSCopyManagedDisplaySpaces").map(|p| {
                        std::mem::transmute::<
                            *mut c_void,
                            unsafe extern "C" fn(c_int) -> Option<NonNull<CFArray>>,
                        >(p)
                    });
                    (main_conn, copy_spaces)
                };
                if let (Some(main_connection_id), Some(copy_managed_display_spaces)) = resolved {
                    return Some(Self {
                        lib,
                        main_connection_id,
                        copy_managed_display_spaces,
                    });
                }
                // SAFETY: `lib` was opened above and is closed cleanly when symbols are absent.
                unsafe {
                    dlclose(lib);
                }
            }
            None
        }

        fn copy_raw_display_spaces(&self) -> Option<Vec<RawDisplaySpaces>> {
            // SAFETY: Resolved `CGSMainConnectionID()` takes no arguments and returns a connection ID.
            let cid = unsafe { (self.main_connection_id)() };
            // SAFETY: Resolved `CGSCopyManagedDisplaySpaces(cid)` follows the CoreFoundation Copy
            // rule (+1 retained `CFArrayRef`), immediately adopted by `CFRetained::from_raw`.
            let arr = unsafe {
                (self.copy_managed_display_spaces)(cid).map(|p| CFRetained::from_raw(p))
            }?;

            let count = arr.count();
            let mut out = Vec::with_capacity(count.max(0) as usize);

            for idx in 0..count {
                // SAFETY: `0 <= idx < arr.count()` is in bounds for `arr`.
                let raw_item = unsafe { arr.value_at_index(idx as CFIndex) };
                let Some(item_nn) = NonNull::new(raw_item.cast_mut()) else {
                    continue;
                };
                // SAFETY: Array entries returned by `CGSCopyManagedDisplaySpaces` are valid
                // CoreFoundation `CFType` objects retained by `arr` for this loop iteration.
                let item = unsafe { item_nn.cast::<CFType>().as_ref() };
                let Some(display_dict) = item.downcast_ref::<CFDictionary>() else {
                    continue;
                };

                let Some(display_identifier) = cf_dict_string(display_dict, "Display Identifier")
                else {
                    continue;
                };

                let current_space_id = cf_dict_dict(display_dict, "Current Space").and_then(|d| {
                    cf_dict_i64(d, "ManagedSpaceID").or_else(|| cf_dict_i64(d, "id64"))
                });

                let mut spaces = Vec::new();
                if let Some(spaces_arr) = cf_dict_array(display_dict, "Spaces") {
                    for s_idx in 0..spaces_arr.count() {
                        // SAFETY: `0 <= s_idx < spaces_arr.count()` is in bounds.
                        let raw_sp = unsafe { spaces_arr.value_at_index(s_idx as CFIndex) };
                        let Some(sp_nn) = NonNull::new(raw_sp.cast_mut()) else {
                            continue;
                        };
                        // SAFETY: Elements of `"Spaces"` are valid `CFType` objects retained by `spaces_arr`.
                        let sp_cf = unsafe { sp_nn.cast::<CFType>().as_ref() };
                        let Some(sp_dict) = sp_cf.downcast_ref::<CFDictionary>() else {
                            continue;
                        };

                        let Some(managed_space_id) = cf_dict_i64(sp_dict, "ManagedSpaceID")
                            .or_else(|| cf_dict_i64(sp_dict, "id64"))
                        else {
                            continue;
                        };
                        let space_type = cf_dict_i64(sp_dict, "type").unwrap_or(0);
                        let tile_mgr_val = cf_dict_value(sp_dict, "TileLayoutManager");
                        let has_tile_layout_manager = tile_mgr_val.is_some();

                        let mut pids = Vec::new();
                        if let Some(pid) = cf_dict_i32(sp_dict, "pid") {
                            pids.push(pid);
                        }
                        if let Some(tile_mgr) =
                            tile_mgr_val.and_then(|v| v.downcast_ref::<CFDictionary>())
                            && let Some(tile_spaces) = cf_dict_array(tile_mgr, "TileSpaces")
                        {
                            for t_idx in 0..tile_spaces.count() {
                                // SAFETY: `0 <= t_idx < tile_spaces.count()` is in bounds.
                                let raw_tile =
                                    unsafe { tile_spaces.value_at_index(t_idx as CFIndex) };
                                let Some(tile_nn) = NonNull::new(raw_tile.cast_mut()) else {
                                    continue;
                                };
                                // SAFETY: Elements of `"TileSpaces"` are valid `CFType` dictionaries.
                                let tile_cf = unsafe { tile_nn.cast::<CFType>().as_ref() };
                                if let Some(tile_dict) = tile_cf.downcast_ref::<CFDictionary>()
                                    && let Some(tile_pid) = cf_dict_i32(tile_dict, "pid")
                                {
                                    pids.push(tile_pid);
                                }
                            }
                        }

                        spaces.push(RawSpaceEntry {
                            managed_space_id,
                            space_type,
                            has_tile_layout_manager,
                            pids,
                        });
                    }
                }

                out.push(RawDisplaySpaces {
                    display_identifier,
                    current_space_id,
                    spaces,
                });
            }

            Some(out)
        }
    }

    impl Drop for SkyLightSpaces {
        fn drop(&mut self) {
            if !self.lib.is_null() {
                // SAFETY: `self.lib` was returned by `dlopen` in `SkyLightSpaces::open` and
                // is closed exactly once on drop.
                unsafe {
                    dlclose(self.lib);
                }
                self.lib = ptr::null_mut();
            }
        }
    }

    fn cf_dict_value_by_cfstr<'a>(dict: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
        // SAFETY: `key` is a valid `CFStringRef` and `dict` is a valid borrowed `CFDictionaryRef`.
        let raw = unsafe { dict.value(ptr::from_ref(key).cast()) };
        let nn = NonNull::new(raw.cast_mut())?;
        // SAFETY: Non-null values stored in CoreFoundation dictionaries are valid `CFType` objects
        // for the lifetime `'a` of `dict`.
        Some(unsafe { nn.cast::<CFType>().as_ref() })
    }

    fn cf_dict_value<'a>(dict: &'a CFDictionary, key: &str) -> Option<&'a CFType> {
        let cf_key = CFString::from_str(key);
        cf_dict_value_by_cfstr(dict, &cf_key)
    }

    fn cf_dict_string(dict: &CFDictionary, key: &str) -> Option<String> {
        cf_dict_value(dict, key)?
            .downcast_ref::<CFString>()
            .map(ToString::to_string)
    }

    fn cf_dict_i64(dict: &CFDictionary, key: &str) -> Option<i64> {
        let num = cf_dict_value(dict, key)?.downcast_ref::<CFNumber>()?;
        num.as_i64().or_else(|| num.as_i32().map(i64::from))
    }

    fn cf_dict_i32(dict: &CFDictionary, key: &str) -> Option<i32> {
        let num = cf_dict_value(dict, key)?.downcast_ref::<CFNumber>()?;
        num.as_i32()
            .or_else(|| num.as_i64().and_then(|v| i32::try_from(v).ok()))
    }

    fn cf_dict_dict<'a>(dict: &'a CFDictionary, key: &str) -> Option<&'a CFDictionary> {
        cf_dict_value(dict, key)?.downcast_ref::<CFDictionary>()
    }

    fn cf_dict_array<'a>(dict: &'a CFDictionary, key: &str) -> Option<&'a CFArray> {
        cf_dict_value(dict, key)?.downcast_ref::<CFArray>()
    }

    fn bundle_id_for_pid(pid: i32) -> Option<String> {
        if pid <= 0 {
            return None;
        }
        autoreleasepool(|_| {
            // SAFETY: `+[NSRunningApplication runningApplicationWithProcessIdentifier:]` takes
            // Darwin `pid_t` (`i32`) and returns a nullable autoreleased `NSRunningApplication`
            // (retained into `Option<Retained<_>>` by `objc2::msg_send!`).
            let app: Option<Retained<NSRunningApplication>> = unsafe {
                msg_send![
                    NSRunningApplication::class(),
                    runningApplicationWithProcessIdentifier: pid
                ]
            };
            app.and_then(|a| a.bundleIdentifier())
                .map(|id| id.to_string())
        })
    }

    /// Queries on-screen windows via public `CGWindowListCopyWindowInfo`, strictly avoiding
    /// `kCGWindowName` so macOS never prompts for Screen Recording permission.
    fn query_window_list_raw() -> Vec<RawWindowInfo> {
        let opts =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let Some(list) = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) else {
            return Vec::new();
        };

        let count = list.count();
        let mut out = Vec::with_capacity(count.max(0) as usize);

        for idx in 0..count {
            // SAFETY: `0 <= idx < list.count()` is in bounds for `list`.
            let raw_item = unsafe { list.value_at_index(idx as CFIndex) };
            let Some(item_nn) = NonNull::new(raw_item.cast_mut()) else {
                continue;
            };
            // SAFETY: Elements of `CGWindowListCopyWindowInfo` are valid `CFDictionary` objects
            // retained by `list` for the duration of this loop.
            let item = unsafe { item_nn.cast::<CFType>().as_ref() };
            let Some(dict) = item.downcast_ref::<CFDictionary>() else {
                continue;
            };

            // SAFETY: `kCGWindowLayer`, `kCGWindowAlpha`, `kCGWindowOwnerPID`, `kCGWindowBounds`,
            // and `kCGWindowOwnerName` are static CoreGraphics CFString constants. We intentionally
            // NEVER read `kCGWindowName` to guarantee zero Screen Recording TCC prompts.
            let (layer_val, alpha_val, pid_val, bounds_val, owner_val) = unsafe {
                (
                    cf_dict_value_by_cfstr(dict, kCGWindowLayer),
                    cf_dict_value_by_cfstr(dict, kCGWindowAlpha),
                    cf_dict_value_by_cfstr(dict, kCGWindowOwnerPID),
                    cf_dict_value_by_cfstr(dict, kCGWindowBounds),
                    cf_dict_value_by_cfstr(dict, kCGWindowOwnerName),
                )
            };

            let Some(layer) = layer_val
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_i32)
            else {
                continue;
            };
            let alpha = alpha_val
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(|n| {
                    n.as_f64()
                        .map(|v| v as f32)
                        .or_else(|| n.as_f32())
                        .or_else(|| n.as_i64().map(|v| v as f32))
                })
                .unwrap_or(1.0);
            let Some(owner_pid) = pid_val
                .and_then(|v| v.downcast_ref::<CFNumber>())
                .and_then(CFNumber::as_i32)
            else {
                continue;
            };
            let Some(bounds_dict) = bounds_val.and_then(|v| v.downcast_ref::<CFDictionary>())
            else {
                continue;
            };

            let mut cg_rect = CGRect::default();
            // SAFETY: `bounds_dict` is a valid CoreGraphics window bounds dictionary and
            // `&mut cg_rect` is a valid aligned pointer to `CGRect`.
            let ok =
                unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds_dict), &mut cg_rect) };
            if !ok {
                continue;
            }

            let owner_name = owner_val
                .and_then(|v| v.downcast_ref::<CFString>())
                .map(ToString::to_string);

            out.push(RawWindowInfo {
                layer,
                alpha,
                bounds: Rect::new(
                    cg_rect.origin.x as f32,
                    cg_rect.origin.y as f32,
                    cg_rect.size.width as f32,
                    cg_rect.size.height as f32,
                ),
                owner_pid,
                owner_name,
            });
        }

        out
    }

    fn query_with_skylight_parts(
        mtm: MainThreadMarker,
        skylight: Option<&SkyLightSpaces>,
    ) -> (
        Vec<DisplayFullscreenState>,
        Vec<DisplayFullscreenState>,
        Vec<DisplayFullscreenState>,
    ) {
        let displays = connected_displays(mtm);
        let primary_uuid = displays
            .iter()
            .find(|d| d.is_primary)
            .or_else(|| displays.first())
            .map(|d| d.uuid.as_str());

        let space_states = skylight
            .and_then(SkyLightSpaces::copy_raw_display_spaces)
            .map(|raw| parse_managed_display_spaces(&raw, primary_uuid, bundle_id_for_pid))
            .unwrap_or_default();

        let self_pid = std::process::id() as i32;
        let windows = query_window_list_raw();
        let window_states =
            detect_window_list_fullscreen(&displays, &windows, self_pid, bundle_id_for_pid);

        let merged = merge_fullscreen_states(space_states.clone(), window_states.clone());
        (space_states, window_states, merged)
    }

    fn query_with_skylight(
        mtm: MainThreadMarker,
        skylight: Option<&SkyLightSpaces>,
    ) -> Vec<DisplayFullscreenState> {
        query_with_skylight_parts(mtm, skylight).2
    }

    /// Queries raw managed display spaces via safe `dlopen`/`dlsym` (`CGSCopyManagedDisplaySpaces`).
    pub fn query_fullscreen_spaces_raw() -> Option<Vec<RawDisplaySpaces>> {
        let skylight = SkyLightSpaces::open()?;
        skylight.copy_raw_display_spaces()
    }

    /// Queries live per-display full-screen states combining managed Spaces + public window-list
    /// borderless full-screen detection (with zero Screen Recording permission prompts).
    pub fn query_fullscreen_states(mtm: MainThreadMarker) -> Vec<DisplayFullscreenState> {
        let skylight = SkyLightSpaces::open();
        query_with_skylight(mtm, skylight.as_ref())
    }

    type EventCallback = Rc<dyn Fn(PlatformEvent)>;

    struct PendingMonitorUpdates {
        active_display: Option<Option<String>>,
        fullscreen_states: Option<Vec<DisplayFullscreenState>>,
        callback: EventCallback,
    }

    struct MonitorInner {
        skylight: Option<SkyLightSpaces>,
        last_states: Vec<DisplayFullscreenState>,
        last_active_uuid: Option<String>,
        on_event: EventCallback,
    }

    impl MonitorInner {
        fn collect_updates(&mut self, mtm: MainThreadMarker) -> PendingMonitorUpdates {
            let next_active = active_display_uuid(mtm);
            let active_display = if next_active != self.last_active_uuid {
                self.last_active_uuid = next_active.clone();
                Some(next_active)
            } else {
                None
            };

            let (space_states, window_states, next_states) =
                query_with_skylight_parts(mtm, self.skylight.as_ref());
            let fullscreen_states = if next_states != self.last_states {
                for event in build_fullscreen_changed_events(
                    &self.last_states,
                    &next_states,
                    &space_states,
                    &window_states,
                ) {
                    event.emit();
                }
                self.last_states = next_states.clone();
                Some(next_states)
            } else {
                None
            };

            PendingMonitorUpdates {
                active_display,
                fullscreen_states,
                callback: Rc::clone(&self.on_event),
            }
        }
    }

    /// Main-thread RAII event-driven full-screen Space & active-display observer.
    ///
    /// Zero polling timers: subscribes to `NSWorkspaceActiveSpaceDidChangeNotification` and
    /// `NSWorkspaceDidActivateApplicationNotification` on `NSWorkspace::sharedWorkspace().notificationCenter()`,
    /// plus `NSApplicationDidChangeScreenParametersNotification` on `NSNotificationCenter::defaultCenter()`,
    /// and unregisters every observer cleanly on `Drop`.
    pub struct FullscreenMonitor {
        _inner: Rc<RefCell<MonitorInner>>,
        initial_states: Vec<DisplayFullscreenState>,
        initial_active_uuid: Option<String>,
        space_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        app_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
        screen_token: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    }

    impl FullscreenMonitor {
        pub fn new(mtm: MainThreadMarker, on_event: impl Fn(PlatformEvent) + 'static) -> Self {
            let skylight = SkyLightSpaces::open();
            let initial_states = query_with_skylight(mtm, skylight.as_ref());
            let initial_active_uuid = active_display_uuid(mtm);

            let inner = Rc::new(RefCell::new(MonitorInner {
                skylight,
                last_states: initial_states.clone(),
                last_active_uuid: initial_active_uuid.clone(),
                on_event: Rc::new(on_event),
            }));

            let queue = NSOperationQueue::mainQueue();
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let default_center = NSNotificationCenter::defaultCenter();

            let make_block = |shared: Rc<RefCell<MonitorInner>>| {
                RcBlock::new(move |_notif: NonNull<NSNotification>| {
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if let Some(mtm) = MainThreadMarker::new() {
                            let pending = shared
                                .try_borrow_mut()
                                .ok()
                                .map(|mut guard| guard.collect_updates(mtm));
                            if let Some(updates) = pending {
                                if let Some(display_uuid) = updates.active_display {
                                    (updates.callback)(PlatformEvent::ActiveDisplayChanged {
                                        display_uuid,
                                    });
                                }
                                if let Some(states) = updates.fullscreen_states {
                                    (updates.callback)(PlatformEvent::FullscreenStateChanged(
                                        states,
                                    ));
                                }
                            }
                        }
                    }))
                    .is_err()
                    {
                        // Never allow a Rust panic to unwind across the Objective-C FFI boundary.
                    }
                })
            };

            let space_block = make_block(Rc::clone(&inner));
            let app_block = make_block(Rc::clone(&inner));
            let screen_block = make_block(Rc::clone(&inner));

            // SAFETY: All three notification names are static AppKit constants; each
            // `addObserverForName_object_queue_usingBlock` call copies its block and returns an
            // opaque observer token removed from its matching center in `Drop`.
            let (space_token, app_token, screen_token) = unsafe {
                let space_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceActiveSpaceDidChangeNotification),
                    None,
                    Some(&queue),
                    &space_block,
                );
                let app_tok = workspace_center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidActivateApplicationNotification),
                    None,
                    Some(&queue),
                    &app_block,
                );
                let screen_tok = default_center.addObserverForName_object_queue_usingBlock(
                    Some(NSApplicationDidChangeScreenParametersNotification),
                    None,
                    Some(&queue),
                    &screen_block,
                );
                (space_tok, app_tok, screen_tok)
            };

            Self {
                _inner: inner,
                initial_states,
                initial_active_uuid,
                space_token,
                app_token,
                screen_token,
            }
        }

        pub fn initial_fullscreen_states(&self) -> Vec<DisplayFullscreenState> {
            self.initial_states.clone()
        }

        pub fn initial_active_display_uuid(&self) -> Option<String> {
            self.initial_active_uuid.clone()
        }
    }

    impl Drop for FullscreenMonitor {
        fn drop(&mut self) {
            let workspace_center = NSWorkspace::sharedWorkspace().notificationCenter();
            let default_center = NSNotificationCenter::defaultCenter();
            // SAFETY: Each token was returned by `addObserverForName_object_queue_usingBlock`
            // on the corresponding notification center and has not been removed yet.
            unsafe {
                workspace_center.removeObserver(self.space_token.as_ref());
                workspace_center.removeObserver(self.app_token.as_ref());
                default_center.removeObserver(self.screen_token.as_ref());
            }
        }
    }

    /// Convenience main-thread installer so `objc2` types never leak across the crate seam.
    pub fn install_fullscreen_monitor(
        on_event: impl Fn(PlatformEvent) + 'static,
    ) -> Option<FullscreenMonitor> {
        MainThreadMarker::new().map(|mtm| FullscreenMonitor::new(mtm, on_event))
    }
}

#[cfg(target_os = "macos")]
pub use imp::{
    FullscreenMonitor, install_fullscreen_monitor, query_fullscreen_spaces_raw,
    query_fullscreen_states,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn primary_display() -> DisplayGeometry {
        DisplayGeometry {
            uuid: "MACBOOK-1800-UUID".into(),
            display_id: 1,
            name: Some("Built-in Retina Display".into()),
            frame: Rect::new(0.0, 0.0, 1800.0, 1169.0),
            visible_frame: Rect::new(0.0, 38.0, 1800.0, 1131.0),
            scale: 2.0,
            safe_area_top: 38.0,
            aux_top_left_width: 790.0,
            aux_top_right_width: 790.0,
            is_primary: true,
        }
    }

    // REG-T182-1: "Notification Center" (with a space) at layer 23 must never count as fullscreen.
    #[test]
    fn notification_center_layer_23_overlay_does_not_trigger_fullscreen() {
        let displays = vec![primary_display()];
        let windows = vec![
            RawWindowInfo {
                layer: 23,
                alpha: 1.0,
                bounds: Rect::new(0.0, 0.0, 1800.0, 1169.0),
                owner_pid: 412,
                owner_name: Some("Notification Center".into()),
            },
            // Defense in depth: even at layer 0, "Notification Center" must be excluded by owner name.
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: Rect::new(0.0, 0.0, 1800.0, 1169.0),
                owner_pid: 413,
                owner_name: Some("Notification Center".into()),
            },
        ];

        let detected = detect_window_list_fullscreen(&displays, &windows, 9999, |_| None);
        assert_eq!(detected.len(), 1);
        assert!(!detected[0].is_fullscreen);
        assert!(detected[0].app_bundle_ids.is_empty());
    }

    #[test]
    fn window_manager_siri_and_system_overlays_do_not_trigger_fullscreen() {
        let displays = vec![primary_display()];
        let full = Rect::new(0.0, 0.0, 1800.0, 1169.0);
        let windows = vec![
            RawWindowInfo {
                layer: 16,
                alpha: 1.0,
                bounds: full,
                owner_pid: 501,
                owner_name: Some("WindowManager".into()),
            },
            RawWindowInfo {
                layer: 17,
                alpha: 1.0,
                bounds: full,
                owner_pid: 502,
                owner_name: Some("WindowManager".into()),
            },
            RawWindowInfo {
                layer: 23,
                alpha: 1.0,
                bounds: full,
                owner_pid: 503,
                owner_name: Some("Siri".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 504,
                owner_name: Some("WindowManager".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 505,
                owner_name: Some("Siri".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 506,
                owner_name: Some("Screenshot".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 507,
                owner_name: Some("screencaptureui".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 508,
                owner_name: Some("MenuBarAgent".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 509,
                owner_name: Some("WindowServer".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 510,
                owner_name: Some("UniversalControl".into()),
            },
            // Even an unknown process at a system overlay layer (>= 16) must not trigger fullscreen.
            RawWindowInfo {
                layer: 16,
                alpha: 1.0,
                bounds: full,
                owner_pid: 511,
                owner_name: Some("UnknownOverlay".into()),
            },
        ];

        let detected = detect_window_list_fullscreen(&displays, &windows, 9999, |_| None);
        assert_eq!(detected.len(), 1);
        assert!(!detected[0].is_fullscreen);
        assert!(detected[0].app_bundle_ids.is_empty());
    }

    #[test]
    fn excluded_apple_system_bundle_id_blocks_unknown_or_localized_owner_name() {
        let displays = vec![primary_display()];
        let full = Rect::new(0.0, 0.0, 1800.0, 1169.0);
        let bundle_ids = [
            "com.apple.notificationcenterui",
            "COM.APPLE.WINDOWMANAGER",
            "com.apple.Siri",
            "com.apple.dock",
            "com.apple.controlcenter",
            "com.apple.Spotlight",
            "com.apple.screencaptureui",
            "com.apple.systemuiserver",
            "com.apple.loginwindow",
            "com.apple.ScreenSaver.Engine",
            "com.apple.universalcontrol",
        ];

        let windows: Vec<RawWindowInfo> = bundle_ids
            .iter()
            .enumerate()
            .map(|(idx, _)| RawWindowInfo {
                layer: 0,
                alpha: 1.0,
                bounds: full,
                owner_pid: 600 + idx as i32,
                owner_name: Some(format!("LocalizedSystemOverlay{idx}")),
            })
            .collect();

        let detected = detect_window_list_fullscreen(&displays, &windows, 9999, |pid| {
            bundle_ids
                .get((pid - 600) as usize)
                .map(|id| (*id).to_string())
        });
        assert_eq!(detected.len(), 1);
        assert!(!detected[0].is_fullscreen);
        assert!(detected[0].app_bundle_ids.is_empty());
    }

    #[test]
    fn zero_alpha_full_display_window_does_not_trigger_fullscreen() {
        let displays = vec![primary_display()];
        let full = Rect::new(0.0, 0.0, 1800.0, 1169.0);
        let windows = vec![
            RawWindowInfo {
                layer: 0,
                alpha: 0.0,
                bounds: full,
                owner_pid: 701,
                owner_name: Some("Google Chrome".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: -0.5,
                bounds: full,
                owner_pid: 702,
                owner_name: Some("Game".into()),
            },
            RawWindowInfo {
                layer: 0,
                alpha: f32::NAN,
                bounds: full,
                owner_pid: 703,
                owner_name: Some("Player".into()),
            },
        ];

        let detected = detect_window_list_fullscreen(&displays, &windows, 9999, |_| {
            Some("com.google.Chrome".into())
        });
        assert_eq!(detected.len(), 1);
        assert!(!detected[0].is_fullscreen);
        assert!(detected[0].app_bundle_ids.is_empty());
    }

    #[test]
    fn real_borderless_app_window_triggers_fullscreen() {
        let displays = vec![primary_display()];
        let full = Rect::new(0.0, 0.0, 1800.0, 1169.0);
        let windows = vec![RawWindowInfo {
            layer: 0,
            alpha: 1.0,
            bounds: full,
            owner_pid: 801,
            owner_name: Some("Google Chrome".into()),
        }];

        let detected = detect_window_list_fullscreen(&displays, &windows, 9999, |pid| {
            (pid == 801).then(|| "com.google.Chrome".into())
        });
        assert_eq!(
            detected,
            vec![DisplayFullscreenState {
                display_uuid: "MACBOOK-1800-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.google.Chrome".into()],
            }]
        );
    }

    #[test]
    fn native_macos_fullscreen_space_triggers_fullscreen() {
        let raw = vec![RawDisplaySpaces {
            display_identifier: "MACBOOK-1800-UUID".into(),
            current_space_id: Some(42),
            spaces: vec![
                RawSpaceEntry {
                    managed_space_id: 1,
                    space_type: 0,
                    has_tile_layout_manager: false,
                    pids: Vec::new(),
                },
                RawSpaceEntry {
                    managed_space_id: 42,
                    space_type: 4,
                    has_tile_layout_manager: false,
                    pids: vec![901],
                },
            ],
        }];

        let parsed = parse_managed_display_spaces(&raw, Some("MACBOOK-1800-UUID"), |pid| {
            (pid == 901).then(|| "com.apple.Safari".into())
        });
        assert_eq!(
            parsed,
            vec![DisplayFullscreenState {
                display_uuid: "MACBOOK-1800-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.apple.Safari".into()],
            }]
        );
    }

    #[test]
    fn fullscreen_changed_diagnostic_event_logs_display_state_source_and_apps() {
        let dir = std::env::temp_dir().join(format!(
            "glance-fullscreen-diag-test-{}",
            std::process::id()
        ));
        std::fs::remove_dir_all(&dir).ok();
        let path = dir.join("Glance.log");
        let logger = diag::Logger::start(diag::Config::new(&path)).expect("start diag logger");

        let previous = vec![DisplayFullscreenState {
            display_uuid: "MACBOOK-1800-UUID".into(),
            is_fullscreen: false,
            app_bundle_ids: Vec::new(),
        }];
        let space_states = vec![DisplayFullscreenState {
            display_uuid: "MACBOOK-1800-UUID".into(),
            is_fullscreen: false,
            app_bundle_ids: Vec::new(),
        }];
        let window_states = vec![DisplayFullscreenState {
            display_uuid: "MACBOOK-1800-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.google.Chrome".into()],
        }];
        let next = merge_fullscreen_states(space_states.clone(), window_states.clone());

        let events =
            build_fullscreen_changed_events(&previous, &next, &space_states, &window_states);
        assert_eq!(events.len(), 1);
        for event in events {
            logger.emit(event);
        }

        // Unchanged state emits no diagnostic events.
        let unchanged =
            build_fullscreen_changed_events(&next, &next, &space_states, &window_states);
        assert!(unchanged.is_empty());

        assert!(logger.flush(std::time::Duration::from_secs(2)));
        let log = std::fs::read_to_string(&path).expect("read diag log");
        let line = log
            .lines()
            .find(|line| line.contains(" code=fullscreen.changed "))
            .unwrap_or_else(|| panic!("expected fullscreen.changed event in log:\n{log}"));
        assert!(line.contains("lvl=info"), "{line}");
        assert!(line.contains("display_uuid=MACBOOK-1800-UUID"), "{line}");
        assert!(line.contains("is_fullscreen=true"), "{line}");
        assert!(line.contains("source=window_list"), "{line}");
        assert!(line.contains("apps=com.google.Chrome"), "{line}");

        std::fs::remove_dir_all(&dir).ok();
    }
}
