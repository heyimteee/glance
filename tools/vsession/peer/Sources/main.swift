import AppKit
import Foundation

// A repo-owned "other app" for the real-tier Settings activation/level tests. It is launched
// only by exact path from the harness, activates itself, owns one normal-level window, writes
// its pid/frame to --peer-out, and is terminated by exact pid by the caller.

let args = CommandLine.arguments
let peerHidden = args.contains("--peer-hidden")
let peerLevel = Int(arg("--peer-level") ?? ProcessInfo.processInfo.environment["GLANCE_PEER_LEVEL"] ?? "0") ?? 0
func arg(_ key: String) -> String? {
    guard let index = args.firstIndex(of: key), index + 1 < args.count else { return nil }
    return args[index + 1]
}

func writeInfo(_ info: [String: Any]) {
    let path = arg("--peer-out") ?? ProcessInfo.processInfo.environment["GLANCE_PEER_OUT"]
    guard let path, let data = try? JSONSerialization.data(withJSONObject: info,
                                                          options: [.prettyPrinted, .sortedKeys]) else {
        return
    }
    try? data.write(to: URL(fileURLWithPath: path), options: .atomic)
}

// The real-input gate proves the Settings panel does not take the keyboard by posting a
// harmless key while this peer is frontmost and checking that the peer received it. This small
// counter is the peer's half of that proof; it is written after every key-down.
var keyCount = 0
func writeKeyState() {
    guard let path = arg("--peer-key-out")
        ?? ProcessInfo.processInfo.environment["GLANCE_PEER_KEY_OUT"] else { return }
    let state: [String: Any] = [
        "pid": getpid(),
        "keys": keyCount,
        "active": NSApp.isActive,
        "key": NSApp.keyWindow != nil,
    ]
    guard let data = try? JSONSerialization.data(withJSONObject: state,
                                                 options: [.prettyPrinted, .sortedKeys]) else {
        return
    }
    try? data.write(to: URL(fileURLWithPath: path), options: .atomic)
}

func discordFrames() -> [CGRect] {
    let pids = Set(NSRunningApplication.runningApplications(withBundleIdentifier: "com.hnc.Discord")
        .map { $0.processIdentifier })
    guard !pids.isEmpty else { return [] }
    let list = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    var frames: [CGRect] = []
    for window in list {
        guard let pid = window[kCGWindowOwnerPID as String] as? pid_t, pids.contains(pid),
              let layer = window[kCGWindowLayer as String] as? Int, layer == 0,
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let x = bounds["X"] as? Double, let y = bounds["Y"] as? Double,
              let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double else {
            continue
        }
        frames.append(CGRect(x: x, y: y, width: w, height: h))
    }
    return frames
}

final class PeerDelegate: NSObject, NSApplicationDelegate {
    var window: NSWindow?
    var keyMonitor: Any?

    func applicationDidFinishLaunching(_ notification: Notification) {
        let screen = NSScreen.main?.frame ?? CGRect(x: 0, y: 0, width: 1800, height: 1169)
        let size = CGSize(width: 800, height: 560)
        let discord = discordFrames()
        var origin: CGPoint?
        if let requested = arg("--peer-origin") {
            let parts = requested.split(separator: ",").compactMap { Double($0) }
            if parts.count == 2 { origin = CGPoint(x: parts[0], y: parts[1]) }
        }
        if origin == nil && peerHidden {
            // Hidden peers sit below the wallpaper; placement is invisible and must not depend
            // on whatever user windows currently cover the bottom row.
            origin = CGPoint(x: screen.minX + 40, y: screen.minY + 40)
        }
        if origin == nil {
            // The no-argument fallback keeps the old bottom-row Discord-safe placement.
            let maxX = screen.maxX - size.width - 40
            var x = screen.minX + 40
            while x <= maxX {
                let candidate = CGRect(x: x, y: screen.minY + 40,
                                       width: size.width, height: size.height)
                let topLeft = CGRect(x: candidate.minX,
                                     y: screen.maxY - candidate.maxY,
                                     width: candidate.width, height: candidate.height)
                if !discord.contains(where: { $0.intersects(topLeft) }) {
                    origin = candidate.origin
                    break
                }
                x += 20
            }
        }
        guard let origin else {
            writeInfo(["ok": false, "pid": getpid(), "error": "no free bottom-left space away from Discord"])
            NSApp.terminate(nil)
            return
        }
        let window = NSWindow(contentRect: CGRect(origin: origin, size: size),
                              styleMask: [.titled, .closable],
                              backing: .buffered, defer: false)
        window.title = "Glance Peer"
        // Hidden peer: the normal window sits in the same below-wallpaper band as the
        // virtual-session windows, so it can be the virtual front without touching the user.
        window.level = NSWindow.Level(rawValue: peerHidden ? -2_147_483_643 : peerLevel)
        window.isReleasedWhenClosed = false
        if peerHidden {
            window.orderFrontRegardless()
        } else {
            window.makeKeyAndOrderFront(nil)
        }
        self.window = window
        if !peerHidden {
            NSApp.activate(ignoringOtherApps: true)
        }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            keyCount += 1
            writeKeyState()
            return event
        }
        for name in [NSApplication.didBecomeActiveNotification,
                     NSApplication.didResignActiveNotification,
                     NSWindow.didBecomeKeyNotification,
                     NSWindow.didResignKeyNotification] {
            NotificationCenter.default.addObserver(
                forName: name, object: nil, queue: .main
            ) { _ in writeKeyState() }
        }
        writeKeyState()
        writeInfo([
            "ok": true,
            "pid": getpid(),
            "bundle": Bundle.main.bundleIdentifier ?? "",
            "window": window.windowNumber,
            "frame": [origin.x, origin.y, size.width, size.height],
            "frame_top": [origin.x, screen.maxY - (origin.y + size.height),
                          size.width, size.height],
            "screen_height": screen.height,
            "discord_windows": discord.count,
            "hidden": peerHidden,
            "level": window.level.rawValue,
        ])
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        false
    }
}

let app = NSApplication.shared
let delegate = PeerDelegate()
app.delegate = delegate
app.setActivationPolicy(peerHidden ? .accessory : .regular)
app.run()
