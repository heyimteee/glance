// Settings panel level ordering — visible-tier check (#155).
//
// The hidden tier can prove the panel's AppKit level, but its routing model compares levels and
// cannot tell an equal-level window that was ordered in front from the user's window. This script
// is the real WindowServer order check:
//
//   peer normal window frontmost and active
//   -> open dev Settings over it          (Settings must be above the peer, both at layer 0)
//   -> click the peer's own window        (peer must come above Settings, no app switch)
//
// It uses only the repo-owned peer and a dev build. It refuses to start while any Discord process
// exists, requires --user-approved-away and an explicit --app, refuses /Applications and the
// production bundle id, and restores the cursor only while it still owns the pointer. Run it from
// the repo root with the user's explicit away token:
//
//   xcrun swiftc -O scripts/settings-level-order.swift -o /tmp/opencode/glance-level-order
//   /tmp/opencode/glance-level-order --user-approved-away <token> \
//       --app /path/to/Glance\ Dev.app
//
// Exit 0 = PASS, 1 = FAIL, 2 = refused/aborted.
import AppKit
import CoreGraphics
import Foundation

// Marks every HID event this script posts; the listen-only detector accepts this tag as ours.
let harnessEventTag: Int64 = 0x474C4E48
var pendingSignal: Int32 = 0
var restoring = false
var didRestore = false
var pressDown = false
var pressDownPoint: CGPoint?
var savedCursor: CGPoint?
/// Where the script itself put the pointer. A pointer more than 3 px away means the user took it.
var placedCursor: CGPoint?
/// The user moved the pointer, or the listen-only detector saw real input, after the script placed it.
var userReturned = false
var peerPID: pid_t?
var devPID: pid_t?
var tempDir: URL?

/// True when the listener saw a hardware event (`pid == 0`) that was not ours. The watch file
/// may also hold process-posted events (`pid != 0`): those are a harness bug, never the user, so
/// they must not latch `userReturned`. This only ever leaves the pointer alone; it never changes
/// the order verdict.
func watchFileShowsUserInput() -> Bool {
    guard let path = ProcessInfo.processInfo.environment["GLANCE_USER_INPUT_WATCH"],
          !path.isEmpty,
          let text = try? String(contentsOfFile: path, encoding: .utf8) else {
        return false
    }
    for line in text.split(whereSeparator: { $0.isNewline }) {
        let trimmed = line.trimmingCharacters(in: .whitespaces)
        if trimmed.isEmpty { continue }
        guard let data = trimmed.data(using: .utf8),
              let raw = try? JSONSerialization.jsonObject(with: data),
              let object = raw as? [String: Any],
              let pid = object["pid"] as? NSNumber else {
            // An unreadable line is not proof of the user.
            continue
        }
        if pid.intValue == 0 {
            return true
        }
    }
    return false
}

/// True when the pointer is no longer at the point the script placed it at.
func cursorMovedAway() -> Bool {
    guard let placed = placedCursor, let current = CGEvent(source: nil)?.location else {
        return false
    }
    let dx = current.x - placed.x
    let dy = current.y - placed.y
    return (dx * dx + dy * dy).squareRoot() > 3
}

/// Latch the user's return: a moved pointer or real input observed by the listen-only detector.
func noteUserReturn() {
    if cursorMovedAway() || watchFileShowsUserInput() {
        userReturned = true
    }
}

/// Put the pointer back only while the script still owns it. A signal abort, a pointer the user
/// moved, or real input means the pointer is theirs; releasing the mouse button and ending the
/// peer/dev apps is still ours to do, and `restore()` does that either way. A run that never moved
/// the pointer has nothing to restore. Clearing `savedCursor` keeps the warp to at most one,
/// wherever it is called from.
func restoreCursorIfAllowed() {
    guard placedCursor != nil, let cursor = savedCursor else {
        savedCursor = nil
        return
    }
    noteUserReturn()
    savedCursor = nil
    placedCursor = nil
    guard !userReturned, pendingSignal == 0 else { return }
    if stageHost {
        _ = stageInputRun(["move"] + pointArgs(cursor))
    } else {
        CGWarpMouseCursorPosition(cursor)
    }
}

func restore() {
    if didRestore { return }
    didRestore = true
    restoring = true
    // A signal can arrive between down and up; release first, while the peer is still alive.
    if pressDown, let point = pressDownPoint {
        pressDown = false
        pressDownPoint = nil
        if let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                            mouseCursorPosition: point, mouseButton: .left) {
            up.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
            up.post(tap: .cghidEventTap)
        }
    }
    for pid in [peerPID, devPID].compactMap({ $0 }) {
        NSRunningApplication(processIdentifier: pid)?.terminate()
    }
    restoreCursorIfAllowed()
    if let temp = tempDir { try? FileManager.default.removeItem(at: temp) }
    restoring = false
}

func noteSignal(_ signalNumber: Int32) {
    if pendingSignal == 0 { pendingSignal = signalNumber }
}

func checkAbort(_ where_: String) {
    guard pendingSignal != 0, !restoring else { return }
    let signalNumber = pendingSignal
    print("LEVEL_ORDER ABORT signal=\(signalNumber) where=\(where_)")
    restore()
    exit(128 + signalNumber)
}

func handleSignal(_ received: Int32) { noteSignal(received) }

func installSignalHandlers() {
    for signalNumber in [SIGINT, SIGTERM, SIGHUP] {
        _ = signal(signalNumber, handleSignal)
    }
}

func die(_ message: String, code: Int32 = 2) -> Never {
    FileHandle.standardError.write(("settings-level-order: \(message)\n").data(using: .utf8)!)
    restore()
    exit(code)
}

func arg(_ name: String) -> String? {
    let args = CommandLine.arguments
    guard let index = args.firstIndex(of: name), index + 1 < args.count else { return nil }
    return args[index + 1]
}

func sleepMs(_ ms: Int) {
    Thread.sleep(forTimeInterval: Double(ms) / 1000.0)
    checkAbort("sleep")
}

func run(_ executable: String, _ arguments: [String]) -> Int32 {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: executable)
    process.arguments = arguments
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    do {
        try process.run()
        process.waitUntilExit()
        return process.terminationStatus
    } catch {
        return -1
    }
}

/// A Stage host (GLANCE_STAGE=1) is a hidden test account with no PostEvent grant: its real
/// click goes through Stage's `stage-input` (genuine HID input over a local Screen Sharing
/// connection into this session only). Coordinates are top-left global points, like CGEvent's.
let stageHost = ProcessInfo.processInfo.environment["GLANCE_STAGE"] == "1"
let stageInput = ProcessInfo.processInfo.environment["GLANCE_STAGE_INPUT"]
    ?? "/Users/Shared/glance-lab/apps/stage-input"

func stageInputRun(_ actions: [String]) -> Bool {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: stageInput)
    process.arguments = ["--settle", "1.0"] + actions
    process.standardOutput = FileHandle.nullDevice
    do {
        try process.run()
        process.waitUntilExit()
        return process.terminationStatus == 0
    } catch {
        return false
    }
}

func pointArgs(_ point: CGPoint) -> [String] {
    [String(Int(point.x.rounded())), String(Int(point.y.rounded()))]
}

/// Only this account's processes: another macOS session's Discord or Glance (the console user's,
/// seen from a Stage account) is not disturbed by this one. On the console it is the same set.
let ownUid = String(getuid())

let token = arg("--user-approved-away") ?? ""
guard !token.isEmpty, !token.hasPrefix("--") else {
    die("visible order check requires --user-approved-away <token>; idle time never authorizes")
}
if run("/usr/bin/pgrep", ["-U", ownUid, "-f", "Discord.app/Contents/MacOS/Discord"]) == 0 {
    die("refusing to start: a Discord process exists")
}
if run("/usr/bin/pgrep", ["-U", ownUid, "-f", "/Applications/Glance.app/Contents/MacOS/Glance"]) == 0 {
    die("refusing to start: the user's production Glance is running; quit it first")
}
if !stageHost && !CGPreflightPostEventAccess() {
    die("refusing to start: no permission to post events for the peer click")
}

installSignalHandlers()
savedCursor = CGEvent(source: nil)?.location
let root = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
let appPath = arg("--app") ?? ProcessInfo.processInfo.environment["GLANCE_LEVEL_APP"]
guard let appPath, !appPath.trimmingCharacters(in: .whitespaces).isEmpty else {
    die("missing --app (or GLANCE_LEVEL_APP); refusing to guess an app path")
}
let appURL = URL(fileURLWithPath: appPath).standardizedFileURL
guard !appURL.path.hasPrefix("/Applications/") else { die("refusing an /Applications app") }
guard let bundle = Bundle(url: appURL),
      let bundleID = bundle.bundleIdentifier,
      bundleID.hasPrefix("com.heyimteee.glance.dev"),
      let executable = bundle.executableURL else {
    die("refusing non-dev app: \(appURL.path)")
}
let peerApp = root.appendingPathComponent("tools/vsession/peer/dist/GlancePeer.app")
let peerExecutable = peerApp.appendingPathComponent("Contents/MacOS/GlancePeer")
if !FileManager.default.isExecutableFile(atPath: peerExecutable.path) {
    let build = root.appendingPathComponent("tools/vsession/peer/build.sh")
    guard run("/bin/sh", [build.path]) == 0 else { die("could not build the repo peer") }
}

let temp = URL(fileURLWithPath: NSTemporaryDirectory())
    .appendingPathComponent("glance-level-order-\(getpid())")
try? FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
tempDir = temp
let peerOut = temp.appendingPathComponent("peer.json")
let peerLog = temp.appendingPathComponent("peer.log")
FileManager.default.createFile(atPath: peerLog.path, contents: nil)
let peerHandle = try? FileHandle(forWritingTo: peerLog)

let peer = Process()
peer.executableURL = peerExecutable
peer.arguments = ["--peer-out", peerOut.path, "--peer-origin", "40,40", "--peer-level", "0"]
peer.standardOutput = peerHandle
peer.standardError = peerHandle
do { try peer.run() } catch { die("could not launch the repo peer: \(error)") }
let peerPid: pid_t = peer.processIdentifier
peerPID = peerPid

func jsonValue(_ path: String) -> [String: Any]? {
    guard let data = FileManager.default.contents(atPath: path),
          let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        return nil
    }
    return object
}
var peerReady = false
for _ in 0..<80 {
    if let object = jsonValue(peerOut.path), (object["ok"] as? Bool) == true {
        peerReady = true
        break
    }
    sleepMs(100)
}
guard peerReady else { die("the repo peer did not report ready") }
let peerRunning = NSRunningApplication(processIdentifier: peerPid)
_ = peerRunning?.activate(options: [.activateIgnoringOtherApps])
sleepMs(300)
guard NSWorkspace.shared.frontmostApplication?.processIdentifier == peerPid else {
    die("the repo peer did not become frontmost")
}

if !NSRunningApplication.runningApplications(withBundleIdentifier: bundleID).isEmpty {
    peer.terminate()
    die("a dev Glance is already running; quit it before the order check")
}
let dataRoot = temp.appendingPathComponent("data")
try? FileManager.default.createDirectory(at: dataRoot, withIntermediateDirectories: true)
let dev = Process()
dev.executableURL = executable
dev.arguments = ["--open-settings", "general"]
dev.environment = ProcessInfo.processInfo.environment.merging([
    "GLANCE_DATA_DIR": dataRoot.path,
]) { _, new in new }
dev.standardOutput = FileHandle.nullDevice
dev.standardError = FileHandle.nullDevice
do { try dev.run() } catch { die("could not launch the dev app: \(error)") }
let devPid: pid_t = dev.processIdentifier
devPID = devPid

// Launching the dev app may take activation; put the peer back in front before Settings opens.
let peerRunningAgain = NSRunningApplication(processIdentifier: peerPid)
_ = peerRunningAgain?.activate(options: [.activateIgnoringOtherApps])
guard NSWorkspace.shared.frontmostApplication?.processIdentifier == peerPid else {
    die("the peer lost the front after launching the dev app")
}

struct Window {
    let pid: pid_t
    let number: CGWindowID
    let layer: Int
    let bounds: CGRect
    let ownerName: String
    let name: String
}
func onScreenWindows() -> [Window] {
    let list = (CGWindowListCopyWindowInfo(
        [.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID
    ) as? [[String: Any]]) ?? []
    return list.compactMap { entry in
        guard let pid = entry[kCGWindowOwnerPID as String] as? pid_t,
              let number = entry[kCGWindowNumber as String] as? CGWindowID,
              let layer = entry[kCGWindowLayer as String] as? Int,
              let boundsDict = entry[kCGWindowBounds as String] as? [String: Any],
              let bounds = CGRect(dictionaryRepresentation: boundsDict as CFDictionary) else {
            return nil
        }
        return Window(
            pid: pid,
            number: number,
            layer: layer,
            bounds: bounds,
            ownerName: entry[kCGWindowOwnerName as String] as? String ?? "",
            name: entry[kCGWindowName as String] as? String ?? ""
        )
    }
}

/// Non-interactive macOS system chrome windows at or above dock level (such as the resident
/// full-screen `Screenshot` / `screencaptureui` overlay at layer 24) do not intercept clicks
/// on our normal-level peer window; user windows at any layer still block the click.
func isSystemChromeOverlay(_ window: Window) -> Bool {
    let dock = Int(CGWindowLevelForKey(.dockWindow))
    guard window.layer >= dock else { return false }
    return [
        "Window Server", "Dock", "SystemUIServer", "ControlCenter",
        "Notification Center", "Siri", "Screenshot",
    ].contains(window.ownerName)
}

func findSettings(_ windows: [Window]) -> Window? {
    windows.first { $0.pid == devPid && $0.layer == 0 && $0.bounds.width >= 600 }
}
func findPeer(_ windows: [Window]) -> Window? {
    windows.first { $0.pid == peerPid && $0.layer == 0 && $0.bounds.width >= 200 }
}

var settings: Window?
for _ in 0..<120 {
    settings = findSettings(onScreenWindows())
    if settings != nil { break }
    sleepMs(100)
}
guard let settings else {
    dev.terminate()
    peer.terminate()
    die("Settings did not appear as a normal-level window")
}
let windowsAtOpen = onScreenWindows()
guard let settingsIndex = windowsAtOpen.firstIndex(where: { $0.number == settings.number }),
      let peerAtOpen = findPeer(windowsAtOpen),
      let peerIndex = windowsAtOpen.firstIndex(where: { $0.number == peerAtOpen.number }) else {
    dev.terminate()
    peer.terminate()
    die("could not locate both windows in the WindowServer order")
}
guard settings.layer == 0, peerAtOpen.layer == 0 else {
    dev.terminate()
    peer.terminate()
    die("both windows must be normal-level; settings=\(settings.layer) peer=\(peerAtOpen.layer)")
}
guard settingsIndex < peerIndex else {
    dev.terminate()
    peer.terminate()
    die("Settings is not above the peer after open (settings=\(settingsIndex) peer=\(peerIndex))")
}
guard !NSWorkspace.shared.frontmostApplication.map({ $0.processIdentifier == devPid })! else {
    dev.terminate()
    peer.terminate()
    die("opening Settings activated the dev app")
}

// Click the peer's own content area below the 28 pt titlebar (avoiding the top-left close
// traffic-light button near `minY + 16`), outside Settings, then check the order flips.
let settingsFrame = settings.bounds
let candidates = [
    CGPoint(x: peerAtOpen.bounds.minX + 24, y: peerAtOpen.bounds.maxY - 24),
    CGPoint(x: peerAtOpen.bounds.maxX - 24, y: peerAtOpen.bounds.maxY - 24),
    CGPoint(x: peerAtOpen.bounds.minX + 24, y: peerAtOpen.bounds.minY + 48),
    CGPoint(x: peerAtOpen.bounds.maxX - 24, y: peerAtOpen.bounds.minY + 48),
]
guard let clickPoint = candidates.first(where: { !settingsFrame.contains($0) }) else {
    dev.terminate()
    peer.terminate()
    die("the peer window is fully covered by Settings; move the peer origin")
}
let topmost = onScreenWindows().first(where: {
    !isSystemChromeOverlay($0) && $0.bounds.contains(clickPoint)
})
guard let owner = topmost?.pid, owner == peerPid else {
    let detail = topmost.map {
        "owner=\($0.ownerName)(\($0.pid)) layer=\($0.layer) bounds=\($0.bounds)"
    } ?? "none"
    die("the topmost window at the click point is not our peer (\(detail)); nothing was posted")
}
if stageHost {
    // One genuine click (move, press, release) in this session; stage-input owns the button, so
    // no press is left for restore() to release.
    placedCursor = clickPoint
    guard stageInputRun(["click"] + pointArgs(clickPoint)) else {
        dev.terminate()
        peer.terminate()
        die("stage-input could not deliver the peer click at \(clickPoint)")
    }
} else {
    CGWarpMouseCursorPosition(clickPoint)
    placedCursor = clickPoint
    sleepMs(80)
}
let source = CGEventSource(stateID: .hidSystemState)
for type in [CGEventType.leftMouseDown, .leftMouseUp] where !stageHost {
    guard let event = CGEvent(
        mouseEventSource: source,
        mouseType: type,
        mouseCursorPosition: clickPoint,
        mouseButton: .left
    ) else { continue }
    event.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
    if type == .leftMouseDown {
        pressDown = true
        pressDownPoint = clickPoint
    } else {
        pressDown = false
        pressDownPoint = nil
    }
    event.post(tap: .cghidEventTap)
    sleepMs(60)
}
sleepMs(500)
restoreCursorIfAllowed()

let windowsAfter = onScreenWindows()
guard let settingsAfter = windowsAfter.firstIndex(where: { $0.pid == devPid && $0.number == settings.number }),
      let peerAfter = windowsAfter.firstIndex(where: { $0.pid == peerPid && $0.number == peerAtOpen.number }) else {
    dev.terminate()
    peer.terminate()
    die("could not locate both windows after the peer click")
}
let frontAfter = NSWorkspace.shared.frontmostApplication?.processIdentifier
let pass = peerAfter < settingsAfter && frontAfter == peerPid
print("LEVEL_ORDER settings=\(settings.number) peer=\(peerAtOpen.number) " +
      "before=settings_above after=\(peerAfter < settingsAfter ? "peer_above" : "settings_above") " +
      "front=\(frontAfter.map(String.init) ?? "?") peer_pid=\(peerPid) dev_pid=\(devPid) " +
      "settings_layer=\(settings.layer) peer_layer=\(peerAtOpen.layer)")
print(pass ? "LEVEL_ORDER PASS" : "LEVEL_ORDER FAIL")

restore()
exit(pass ? 0 : 1)
