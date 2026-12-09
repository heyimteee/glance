use std::collections::HashMap;

use glance_core::display::{DisplayFullscreenState, DisplayGeometry, Rect};
use glance_macos::fullscreen::{
    RawDisplaySpaces, RawSpaceEntry, RawWindowInfo, detect_window_list_fullscreen,
    merge_fullscreen_states, parse_managed_display_spaces,
};

fn macbook_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "MACBOOK-UUID".into(),
        display_id: 1,
        name: Some("Built-in Retina Display".into()),
        frame: Rect::new(0.0, 0.0, 1512.0, 982.0),
        visible_frame: Rect::new(0.0, 38.0, 1512.0, 944.0),
        scale: 2.0,
        safe_area_top: 38.0,
        aux_top_left_width: 657.0,
        aux_top_right_width: 657.0,
        is_primary: true,
    }
}

fn studio_display() -> DisplayGeometry {
    DisplayGeometry {
        uuid: "STUDIO-UUID".into(),
        display_id: 2,
        name: Some("Studio Display".into()),
        frame: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
        visible_frame: Rect::new(1512.0, 25.0, 2560.0, 1415.0),
        scale: 2.0,
        safe_area_top: 0.0,
        aux_top_left_width: 0.0,
        aux_top_right_width: 0.0,
        is_primary: false,
    }
}

#[test]
fn parses_managed_display_spaces_desktop_fullscreen_split_view_and_main_alias() {
    let pid_map: HashMap<i32, &str> = HashMap::from([
        (101, "com.apple.Safari"),
        (202, "com.spotify.client"),
        (303, "com.apple.finder"),
    ]);

    let raw = vec![
        // "Main" alias when macOS "Displays have separate Spaces" is disabled maps to primary UUID.
        RawDisplaySpaces {
            display_identifier: "Main".into(),
            current_space_id: Some(10),
            spaces: vec![
                RawSpaceEntry {
                    managed_space_id: 1,
                    space_type: 0,
                    has_tile_layout_manager: false,
                    pids: Vec::new(),
                },
                RawSpaceEntry {
                    managed_space_id: 10,
                    space_type: 4,
                    has_tile_layout_manager: true,
                    pids: vec![303, 202, 202],
                },
            ],
        },
        // Secondary display on regular desktop space (type 0, no TileLayoutManager).
        RawDisplaySpaces {
            display_identifier: "STUDIO-UUID".into(),
            current_space_id: Some(20),
            spaces: vec![
                RawSpaceEntry {
                    managed_space_id: 20,
                    space_type: 0,
                    has_tile_layout_manager: false,
                    pids: Vec::new(),
                },
                RawSpaceEntry {
                    managed_space_id: 21,
                    space_type: 4,
                    has_tile_layout_manager: false,
                    pids: vec![101],
                },
            ],
        },
    ];

    let parsed = parse_managed_display_spaces(&raw, Some("MACBOOK-UUID"), |pid| {
        pid_map.get(&pid).map(|s| (*s).to_string())
    });

    assert_eq!(
        parsed,
        vec![
            DisplayFullscreenState {
                display_uuid: "MACBOOK-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.apple.finder".into(), "com.spotify.client".into()],
            },
            DisplayFullscreenState {
                display_uuid: "STUDIO-UUID".into(),
                is_fullscreen: false,
                app_bundle_ids: Vec::new(),
            },
        ]
    );
}

#[test]
fn detects_borderless_fullscreen_window_without_false_positives_on_maximized_system_or_self_windows()
 {
    let displays = vec![macbook_display(), studio_display()];
    let self_pid = 9999;
    let pid_map: HashMap<i32, &str> = HashMap::from([
        (42, "com.apple.Music"),
        (77, "com.valvesoftware.steam.game"),
        (9999, "dev.glance.app"),
    ]);

    let windows = vec![
        // Glance's own panel must NEVER trigger full-screen.
        RawWindowInfo {
            layer: 27,
            alpha: 1.0,
            bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
            owner_pid: self_pid,
            owner_name: Some("Glance".into()),
        },
        // System Wallpaper / Dock / menu bar / overlay above layer 15 must NEVER trigger.
        RawWindowInfo {
            layer: -2_147_483_623,
            alpha: 1.0,
            bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
            owner_pid: 50,
            owner_name: Some("Wallpaper".into()),
        },
        RawWindowInfo {
            layer: 25,
            alpha: 1.0,
            bounds: Rect::new(0.0, 0.0, 1512.0, 982.0),
            owner_pid: 51,
            owner_name: Some("ScreenDimmer".into()),
        },
        // Normal maximized window starting below menu bar (`y = 38.0`) must NOT trigger.
        RawWindowInfo {
            layer: 0,
            alpha: 1.0,
            bounds: Rect::new(0.0, 38.0, 1512.0, 944.0),
            owner_pid: 42,
            owner_name: Some("Music".into()),
        },
        // Borderless full-screen game covering entire Studio Display frame (`1512..4072, 0..1440`).
        RawWindowInfo {
            layer: 0,
            alpha: 1.0,
            bounds: Rect::new(1512.0, 0.0, 2560.0, 1440.0),
            owner_pid: 77,
            owner_name: Some("Game".into()),
        },
    ];

    let detected = detect_window_list_fullscreen(&displays, &windows, self_pid, |pid| {
        pid_map.get(&pid).map(|s| (*s).to_string())
    });

    assert_eq!(
        detected,
        vec![
            DisplayFullscreenState {
                display_uuid: "MACBOOK-UUID".into(),
                is_fullscreen: false,
                app_bundle_ids: Vec::new(),
            },
            DisplayFullscreenState {
                display_uuid: "STUDIO-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.valvesoftware.steam.game".into()],
            },
        ]
    );
}

#[test]
fn merges_spaces_and_window_list_preserving_spaces_split_view_and_adding_borderless_fullscreen() {
    let spaces = vec![
        DisplayFullscreenState {
            display_uuid: "MACBOOK-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.apple.Safari".into(), "com.spotify.client".into()],
        },
        DisplayFullscreenState {
            display_uuid: "STUDIO-UUID".into(),
            is_fullscreen: false,
            app_bundle_ids: Vec::new(),
        },
    ];
    let windows = vec![
        DisplayFullscreenState {
            display_uuid: "MACBOOK-UUID".into(),
            is_fullscreen: false,
            app_bundle_ids: Vec::new(),
        },
        DisplayFullscreenState {
            display_uuid: "STUDIO-UUID".into(),
            is_fullscreen: true,
            app_bundle_ids: vec!["com.vlc.player".into()],
        },
    ];

    let merged = merge_fullscreen_states(spaces, windows);
    assert_eq!(
        merged,
        vec![
            DisplayFullscreenState {
                display_uuid: "MACBOOK-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.apple.Safari".into(), "com.spotify.client".into()],
            },
            DisplayFullscreenState {
                display_uuid: "STUDIO-UUID".into(),
                is_fullscreen: true,
                app_bundle_ids: vec!["com.vlc.player".into()],
            },
        ]
    );
}
