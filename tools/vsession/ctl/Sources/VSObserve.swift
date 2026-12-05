import Foundation
import CoreGraphics
import AppKit

struct VSWindow {
    let number: Int
    let pid: Int32
    let layer: Int
    let bounds: CGRect
    let alpha: Double
    let onscreen: Bool
    let owner: String
    let name: String

    var object: [String: Any] {
        ["id": number, "pid": pid, "layer": layer,
         "x": bounds.minX, "y": bounds.minY, "w": bounds.width, "h": bounds.height,
         "alpha": alpha, "onscreen": onscreen, "owner": owner, "name": name]
    }
}

func windowList(pid: Int32? = nil, onscreenOnly: Bool = true) -> [VSWindow] {
    let options: CGWindowListOption = onscreenOnly ? [.optionOnScreenOnly] : [.optionAll]
    guard let raw = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] else {
        return []
    }
    var windows: [VSWindow] = []
    for entry in raw {
        let ownerPid = (entry[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value ?? 0
        if let pid, ownerPid != pid { continue }
        let number = (entry[kCGWindowNumber as String] as? NSNumber)?.intValue ?? 0
        let layer = (entry[kCGWindowLayer as String] as? NSNumber)?.intValue ?? 0
        let alpha = (entry[kCGWindowAlpha as String] as? NSNumber)?.doubleValue ?? 0
        let onscreen = (entry[kCGWindowIsOnscreen as String] as? NSNumber)?.boolValue ?? false
        var bounds = CGRect.zero
        if let dictionary = entry[kCGWindowBounds as String] as? [String: Any] {
            bounds = CGRect(x: (dictionary["X"] as? NSNumber)?.doubleValue ?? 0,
                            y: (dictionary["Y"] as? NSNumber)?.doubleValue ?? 0,
                            width: (dictionary["Width"] as? NSNumber)?.doubleValue ?? 0,
                            height: (dictionary["Height"] as? NSNumber)?.doubleValue ?? 0)
        }
        windows.append(VSWindow(
            number: number, pid: ownerPid, layer: layer, bounds: bounds, alpha: alpha,
            onscreen: onscreen,
            owner: entry[kCGWindowOwnerName as String] as? String ?? "?",
            name: entry[kCGWindowName as String] as? String ?? ""))
    }
    return windows
}

func screenPointSize() -> CGSize {
    NSScreen.screens.first?.frame.size ?? CGSize.zero
}

func lowestWallpaperLayer() -> Int? {
    let size = screenPointSize()
    let desktop = Int(CGWindowLevelForKey(.desktopWindow))
    var lowest: Int?
    for window in windowList(onscreenOnly: true) where window.layer < desktop {
        if window.bounds.width + 0.5 < size.width || window.bounds.height + 0.5 < size.height {
            continue
        }
        lowest = min(lowest ?? window.layer, window.layer)
    }
    return lowest
}

func stackObject() -> [String: Any] {
    let size = screenPointSize()
    let desktop = Int(CGWindowLevelForKey(.desktopWindow))
    let below = windowList(onscreenOnly: true).filter { $0.layer < desktop }
    return [
        "screen": [size.width, size.height],
        "levels": [
            "minimum": Int(CGWindowLevelForKey(.minimumWindow)),
            "desktop": desktop,
        ],
        "lowest_wallpaper": lowestWallpaperLayer() ?? NSNull(),
        "windows": below.map { $0.object },
    ]
}

func focusObject() -> [String: Any] {
    let front = NSWorkspace.shared.frontmostApplication
    let frontString = front.map { "\($0.localizedName ?? "?")(\($0.processIdentifier))" } ?? "?"
    return [
        "front": frontString,
        "front_pid": front?.processIdentifier ?? 0,
        "front_bundle": front?.bundleIdentifier ?? "?",
        "keyboard": axSystemFocusedApplication(),
        "hid_idle_seconds": hidIdleSeconds(),
    ]
}

func appWindows(_ pid: Int32) -> [VSWindow] {
    windowList(pid: pid, onscreenOnly: true)
}
