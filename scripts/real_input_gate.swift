// REG-076, REG-104, REG-106, REG-130: see docs/regressions.md
// Real-input certification for the #84 Settings panel (opt-in; moves the real cursor).
//
// Preconditions (enforced by the caller): the user is away and has allowed real input for this
// run. This script never touches Discord, never reads the pasteboard, never requests Calendar.
//
// It NEVER launches or activates a user app (including TextEdit, Discord, Helium or the user's
// Glance). It launches only the exact .dev test build and the repo-owned peer; the user's
// TextEdit PIDs/windows are recorded read-only and verified untouched.
//
// Usage: real_input_gate --user-approved-away TOKEN [--runs N] [--report-out F] [legacy N].
// INT/TERM/HUP release a posted button or key, restore the real cursor and quit the test apps.

import AppKit
import ApplicationServices
import CoreGraphics
import Darwin
import Foundation

// REG-T156-1: pure fixture mode. It classifies recorded window lists only: it starts no app,
// reads no screen, shows no window and posts no event. Kept before any WindowServer setup.
if CommandLine.arguments.contains("--reg-t156-fixtures") {
    exit(runFixtures())
}

let screenHeight = NSScreen.screens.first?.frame.height ?? 1169
let screenWidth = NSScreen.screens.first?.frame.width ?? 1800
// Marks every HID event this gate posts so the listen-only user-input detector ignores it.
let harnessEventTag: Int64 = 0x474C4E48

// A signal handler only records the number; every wait polls it, and `usleep` returns early
// because the signal interrupts it. The main thread then releases a held button, restores the
// real cursor and quits the test apps before exiting.
var pendingSignal: Int32 = 0
var restoring = false

/// A posted mouse press, tracked so no exit path can leave the button down.
struct PressState {
    private(set) var isDown = false
    init() {}
    mutating func began() { isDown = true }
    mutating func ended() { isDown = false }
}

var press = PressState()
var pressDownPoint: CGPoint?
var pressedKey: CGKeyCode?

typealias SkyMainCID = @convention(c) () -> Int32
typealias SkyFindWindow = @convention(c) (Int32, Int32, Int32, Int32,
                                          UnsafeMutablePointer<CGPoint>,
                                          UnsafeMutablePointer<CGPoint>,
                                          UnsafeMutablePointer<UInt32>,
                                          UnsafeMutablePointer<Int32>) -> Int32
typealias SkyConnPID = @convention(c) (Int32, UnsafeMutablePointer<pid_t>) -> Int32
let skyHandle = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
let skyMainCID = skyHandle.flatMap { dlsym($0, "SLSMainConnectionID") }
    .map { unsafeBitCast($0, to: SkyMainCID.self) }
let skyFindWindow = skyHandle.flatMap { dlsym($0, "SLSFindWindowAndOwner") }
    .map { unsafeBitCast($0, to: SkyFindWindow.self) }
let skyConnPID = skyHandle.flatMap { dlsym($0, "SLSConnectionGetPID") }
    .map { unsafeBitCast($0, to: SkyConnPID.self) }

func wsAnswer(_ topLeft: CGPoint) -> (pid: pid_t, wid: UInt32, level: Int) {
    guard let skyMainCID, let skyFindWindow, let skyConnPID else {
        return (0, 0, Int.min)
    }
    var screen = topLeft
    var local = CGPoint.zero
    var wid: UInt32 = 0
    var owner: Int32 = 0
    var pid: pid_t = 0
    _ = skyFindWindow(skyMainCID(), 0, 1, 0, &screen, &local, &wid, &owner)
    if wid != 0 { _ = skyConnPID(owner, &pid) }
    var level = Int.min
    if wid != 0,
       let info = CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(wid)) as? [[String: Any]],
       let first = info.first,
       let number = first[kCGWindowLayer as String] as? NSNumber {
        level = number.intValue
    }
    return (pid, wid, level)
}

func wsAllows(_ topLeft: CGPoint, click: Bool) -> Bool {
    let answer = wsAnswer(topLeft)
    if answer.wid == 0 { return true }
    let ours = [running(devBundle)?.processIdentifier, peerPID].compactMap { $0 }
    if ours.contains(answer.pid) { return true }
    if !click && answer.pid == 658 && answer.level < -1_000_000 { return true }
    return false
}

func raisedBase() -> Int {
    if let text = ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_RAISED_BASE"],
       let value = Int(text), value > 0 {
        return value
    }
    let list = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    let dock = Int(CGWindowLevelForKey(.dockWindow))
    var highest = 0
    for window in list {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner != getpid(),
              let layer = window[kCGWindowLayer as String] as? Int, layer < dock else { continue }
        let name = window[kCGWindowOwnerName as String] as? String ?? ""
        if ["Window Server", "Dock", "SystemUIServer", "ControlCenter",
            "Notification Center", "Siri", "Screenshot"].contains(name) { continue }
        highest = max(highest, layer)
    }
    return max(1, highest + 1)
}

/// Pure free-region search in WindowServer top-left coordinates: slide a rectangle over the
/// screen, reject any overlap with a user window or the other harness window, and return the
/// first clear origin. Everything is read-only; no user window is moved.
func freeOrigin(size: CGSize, avoid: [CGRect] = [], margin: Double = 20,
                step: Double = 20) -> CGPoint? {
    guard size.width + 2 * margin <= screenWidth,
          size.height + 2 * margin <= screenHeight else { return nil }
    if ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_ABOVE_USER"] == "1" {
        // Approved calibration override: the test window is raised above Discord; the WS owner
        // is re-verified immediately before every real event. No user window is moved.
        var x = margin
        let y = screenHeight - size.height - margin
        while x + size.width + margin <= screenWidth {
            let candidate = CGRect(x: x, y: y, width: size.width, height: size.height)
            if !avoid.contains(where: { $0.intersects(candidate.insetBy(dx: -margin, dy: -margin)) }) {
                return candidate.origin
            }
            x += size.width + margin
        }
        return nil
    }
    var y = margin
    while y + size.height + margin <= screenHeight {
        var x = margin
        while x + size.width + margin <= screenWidth {
            let candidate = CGRect(x: x, y: y, width: size.width, height: size.height)
            let expanded = candidate.insetBy(dx: -margin, dy: -margin)
            if avoid.contains(where: { $0.intersects(expanded) }) { x += step; continue }
            var clear = true
            var sx = candidate.minX
            while sx <= candidate.maxX && clear {
                var sy = candidate.minY
                while sy <= candidate.maxY && clear {
                    if !wsAllows(CGPoint(x: sx, y: sy), click: false) { clear = false }
                    sy += max(step, 40)
                }
                sx += max(step, 40)
            }
            if clear { return candidate.origin }
            x += step
        }
        y += step
    }
    return nil
}

func screenChromeObstacles() -> [CGRect] {
    let frame = NSScreen.main?.frame ?? CGRect(x: 0, y: 0, width: screenWidth,
                                               height: screenHeight)
    let visible = NSScreen.main?.visibleFrame ?? frame
    var result: [CGRect] = []
    let top = screenHeight - visible.maxY
    let bottom = visible.minY
    let left = visible.minX
    let right = screenWidth - visible.maxX
    if top > 0 { result.append(CGRect(x: 0, y: 0, width: screenWidth, height: top)) }
    if bottom > 0 { result.append(CGRect(x: 0, y: screenHeight - bottom,
                                         width: screenWidth, height: bottom)) }
    if left > 0 { result.append(CGRect(x: 0, y: 0, width: left, height: screenHeight)) }
    if right > 0 { result.append(CGRect(x: screenWidth - right, y: 0,
                                        width: right, height: screenHeight)) }
    return result
}

/// Every on-screen window owned by another process, on any level, plus the menu bar/Dock
/// chrome. The only safe real-cursor surface is a point whose topmost window is ours.
func screenObstacles() -> [CGRect] {
    let ours = [running(devBundle)?.processIdentifier, peerPID].compactMap { $0 }
    let list = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    var result = screenChromeObstacles()
    for window in list {
        guard let pid = window[kCGWindowOwnerPID as String] as? pid_t, !ours.contains(pid),
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let x = bounds["X"] as? Double, let y = bounds["Y"] as? Double,
              let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double else {
            continue
        }
        result.append(CGRect(x: x, y: y, width: w, height: h))
    }
    return result
}

/// Scratch files: this account's own root (`GLANCE_TMP_ROOT`, set on a Stage host) or the
/// console default. A fixed /tmp path belongs to whichever account created it first.
let scratch: String = {
    let root = ProcessInfo.processInfo.environment["GLANCE_TMP_ROOT"].flatMap { $0.isEmpty ? nil : $0 }
        ?? "/tmp/opencode"
    try? FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
    return root
}()

/// A Stage host (GLANCE_STAGE=1) is a hidden test account without a PostEvent grant. Its real
/// input goes through Stage's `stage-input serve`: one local Screen Sharing connection into this
/// session only, genuine HID-level events, one acknowledged line per event so the down/up and key
/// timing stays exactly as with CGEventPost. Coordinates are CG global points (top-left).
let stageHost = ProcessInfo.processInfo.environment["GLANCE_STAGE"] == "1"

final class StageInput {
    private let process = Process()
    private let input = Pipe()
    private let output = Pipe()

    init?(path: String) {
        process.executableURL = URL(fileURLWithPath: path)
        process.arguments = ["--settle", "1.0", "serve"]
        process.standardInput = input
        process.standardOutput = output
        do { try process.run() } catch { return nil }
    }

    /// Send one line and wait for its answer; false on `err`, EOF or a dead helper.
    func send(_ line: String) -> Bool {
        guard process.isRunning, let data = (line + "\n").data(using: .utf8) else { return false }
        input.fileHandleForWriting.write(data)
        var answer = Data()
        while true {
            let byte = output.fileHandleForReading.readData(ofLength: 1)
            if byte.isEmpty { return false }
            if byte.first == 0x0A { break }
            answer.append(byte)
        }
        return String(data: answer, encoding: .utf8) == "ok"
    }

    func close() {
        if process.isRunning, let data = "quit\n".data(using: .utf8) {
            input.fileHandleForWriting.write(data)
            process.waitUntilExit()
        }
    }
}

var stageInputSession: StageInput?

/// Send one Stage input line. `fatal` aborts the run like a refused post; release paths pass
/// false so a failing helper cannot recurse into restore().
@discardableResult
func stageSend(_ line: String, fatal: Bool = true) -> Bool {
    if stageInputSession == nil {
        let path = ProcessInfo.processInfo.environment["GLANCE_STAGE_INPUT"]
            ?? "/Users/Shared/glance-lab/apps/stage-input"
        stageInputSession = StageInput(path: path)
    }
    let ok = stageInputSession?.send(line) ?? false
    if !ok && fatal {
        print("REAL ABORT stage_input_failed line=\(line)")
        restore()
        exit(7)
    }
    return ok
}

func stagePoint(_ point: CGPoint) -> String {
    "\(Int(point.x.rounded())) \(Int(point.y.rounded()))"
}

/// CG virtual key codes this gate posts, by RFB key name. Anything else is refused on Stage.
func stageKeyName(_ code: CGKeyCode) -> String? {
    switch code {
    case 0: return "a"
    case 36, 76: return "return"
    case 48: return "tab"
    case 53: return "escape"
    case 123: return "left"
    case 124: return "right"
    case 125: return "down"
    case 126: return "up"
    default: return nil
    }
}

func quartz(_ point: CGPoint) -> CGPoint {
    CGPoint(x: point.x, y: screenHeight - point.y)
}

func sleepMs(_ ms: Int) {
    usleep(useconds_t(ms * 1000))
    checkAbort("sleep")
}

/// Release a button or key this gate posted, at the point it went down. Called from every
/// abort path and at the top of `restore`: a TERM between down and up must not leave either held.
func releaseHeldInput() {
    if stageHost {
        if let code = pressedKey {
            pressedKey = nil
            if let name = stageKeyName(code) { stageSend("keyup \(name)", fatal: false) }
        }
        guard press.isDown else { return }
        press.ended()
        if let point = pressDownPoint { stageSend("up \(stagePoint(point))", fatal: false) }
        pressDownPoint = nil
        return
    }
    if let code = pressedKey {
        pressedKey = nil
        let source = CGEventSource(stateID: .hidSystemState)
        if let up = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false) {
            up.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
            up.post(tap: .cghidEventTap)
        }
    }
    guard press.isDown else { return }
    press.ended()
    guard let point = pressDownPoint else { return }
    pressDownPoint = nil
    if let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                        mouseCursorPosition: point, mouseButton: .left) {
        up.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        up.post(tap: .cghidEventTap)
    }
}

func noteSignal(_ signalNumber: Int32) {
    // Keep the first signal: the number is also the exit code.
    if pendingSignal == 0 { pendingSignal = signalNumber }
}

/// Exit paths bypass Swift's top-level `defer`, so a caught INT/TERM/HUP runs the real restore
/// from the main thread at the next wait. Never run this from the signal handler itself.
func checkAbort(_ where_: String) {
    guard pendingSignal != 0, !restoring else { return }
    let signalNumber = pendingSignal
    print("REAL ABORT signal=\(signalNumber) where=\(where_)")
    restore()
    exit(128 + signalNumber)
}

func handleSignal(_ received: Int32) {
    noteSignal(received)
}

func installSignalHandlers() {
    for signalNumber in [SIGINT, SIGTERM, SIGHUP] {
        _ = signal(signalNumber, handleSignal)
    }
}

func abortIfUserWindow(_ topLeft: CGPoint, _ where_: String, click: Bool) {
    let answer = wsAnswer(topLeft)
    guard !wsAllows(topLeft, click: click) else { return }
    print("REAL ABORT no_go where=\(where_) point=\(topLeft.x),\(topLeft.y) pid=\(answer.pid) wid=\(answer.wid) level=\(answer.level)")
    restore()
    exit(5)
}

func postMouse(_ type: CGEventType, at point: CGPoint) {
    abortIfUserWindow(quartz(point), "postMouse", click: type != .mouseMoved)
    if stageHost {
        let verb = type == .leftMouseDown ? "down" : type == .leftMouseUp ? "up" : "move"
        stageSend("\(verb) \(stagePoint(quartz(point)))")
        if type == .leftMouseDown {
            press.began()
            pressDownPoint = quartz(point)
        } else if type == .leftMouseUp {
            press.ended()
            pressDownPoint = nil
        }
        expectedCursor = quartz(point)
        return
    }
    // Plain moves (nil source) match the standalone probe that successfully wakes the passive
    // notch edge monitor; clicks keep the HID source.
    let source: CGEventSource? = type == .mouseMoved ? nil : CGEventSource(stateID: .hidSystemState)
    guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: quartz(point), mouseButton: .left) else { return }
    event.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
    if type != .mouseMoved {
        event.setIntegerValueField(.mouseEventClickState, value: 1)
    }
    event.post(tap: .cghidEventTap)
    if type == .leftMouseDown {
        press.began()
        pressDownPoint = quartz(point)
    } else if type == .leftMouseUp {
        press.ended()
        pressDownPoint = nil
    }
    expectedCursor = quartz(point)
}

func click(_ point: CGPoint) {
    postMouse(.mouseMoved, at: point)
    sleepMs(40)
    postMouse(.leftMouseDown, at: point)
    sleepMs(70)
    postMouse(.leftMouseUp, at: point)
    sleepMs(160)
}

func quartzMove(_ point: CGPoint) {
    abortIfUserWindow(point, "quartzMove", click: false)
    if stageHost {
        stageSend("move \(stagePoint(point))")
    } else if let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                           mouseCursorPosition: point, mouseButton: .left) {
        event.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        event.post(tap: .cghidEventTap)
    }
    expectedCursor = point
    sleepMs(90)
}

func quartzClick(_ point: CGPoint) {
    quartzMove(point)
    sleepMs(40)
    if stageHost {
        stageSend("down \(stagePoint(point))")
        press.began()
        pressDownPoint = point
        sleepMs(70)
        stageSend("up \(stagePoint(point))")
        press.ended()
        pressDownPoint = nil
        sleepMs(160)
        return
    }
    if let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown,
                          mouseCursorPosition: point, mouseButton: .left) {
        down.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        down.post(tap: .cghidEventTap)
        press.began()
        pressDownPoint = point
    }
    sleepMs(70)
    if let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp,
                        mouseCursorPosition: point, mouseButton: .left) {
        up.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        up.post(tap: .cghidEventTap)
        press.ended()
        pressDownPoint = nil
    }
    sleepMs(160)
}

func key(_ code: CGKeyCode, flags: CGEventFlags = []) {
    // Right before Tab/Esc/arrows/Return, the front app (the key window's owner) must be ours.
    // The cheapest reliable check is the front bundle; a foreign key window would receive the
    // key otherwise.
    let guardedKeys: Set<CGKeyCode> = [36, 48, 53, 76, 123, 124, 125, 126]
    if guardedKeys.contains(code) {
        let front = frontmostBundle()
        guard front == devBundle || front == peerBundle else {
            print("REAL ABORT keyboard_not_ours where=key code=\(code) front=\(front ?? "?")")
            restore()
            exit(6)
        }
    }
    if stageHost {
        guard flags.isEmpty, let name = stageKeyName(code) else {
            print("REAL ABORT stage_input_key_unsupported code=\(code) flags=\(flags.rawValue)")
            restore()
            exit(7)
        }
        stageSend("keydown \(name)")
        pressedKey = code
        sleepMs(35)
        stageSend("keyup \(name)")
        pressedKey = nil
        sleepMs(70)
        return
    }
    let source = CGEventSource(stateID: .hidSystemState)
    if let down = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: true) {
        down.flags = flags
        down.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        down.post(tap: .cghidEventTap)
        pressedKey = code
    }
    sleepMs(35)
    if let up = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false) {
        up.flags = flags
        up.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        up.post(tap: .cghidEventTap)
        pressedKey = nil
    }
    sleepMs(70)
}

func frontmostBundle() -> String? {
    NSWorkspace.shared.frontmostApplication?.bundleIdentifier
}

func running(_ bundle: String) -> NSRunningApplication? {
    NSRunningApplication.runningApplications(withBundleIdentifier: bundle).first
}

func terminate(_ app: NSRunningApplication, label: String, waitMs: Int = 2000) {
    let pid = app.processIdentifier
    app.terminate()
    var waited = 0
    while app.isTerminated == false && waited < waitMs {
        sleepMs(60)
        waited += 60
    }
    if app.isTerminated == false {
        kill(pid, SIGTERM)
        sleepMs(300)
    }
    print("REAL quit \(label) pid=\(pid)")
}

func read(_ path: String) -> String {
    (try? String(contentsOfFile: path, encoding: .utf8)) ?? ""
}

struct Targets {
    var status: CGRect?
    var rows: [Int: CGRect] = [:]
    var controls: [String: CGRect] = [:]
    var reach: [String: Bool] = [:]
    var window: CGRect?
    var windowNumber: Int?
}

func parseRect(_ parts: [String]) -> CGRect? {
    var x = 0.0, y = 0.0, w = 0.0, h = 0.0
    for part in parts {
        let kv = part.split(separator: "=", maxSplits: 1).map(String.init)
        guard kv.count == 2, let value = Double(kv[1]) else { continue }
        switch kv[0] {
        case "x": x = value
        case "y": y = value
        case "w": w = value
        case "h": h = value
        default: break
        }
    }
    return w > 0 && h > 0 ? CGRect(x: x, y: y, width: w, height: h) : nil
}

func parseTargets(_ text: String) -> Targets {
    var targets = Targets()
    for line in text.split(separator: "\n") {
        let parts = line.split(separator: " ").map(String.init)
        guard let first = parts.first, let rect = parseRect(parts) else { continue }
        switch first {
        case "status": targets.status = rect
        case "window":
            targets.window = rect
            if let numberPart = parts.first(where: { $0.hasPrefix("number=") }) {
                targets.windowNumber = Int(numberPart.dropFirst("number=".count))
            }
        case "row":
            if let indexPart = parts.first(where: { $0.hasPrefix("index=") }),
               let index = Int(indexPart.dropFirst("index=".count)) {
                targets.rows[index] = rect
            }
        case "ctl":
            if let idPart = parts.first(where: { $0.hasPrefix("id=") }) {
                let id = String(idPart.dropFirst(3))
                targets.controls[id] = rect
                if let reachPart = parts.first(where: { $0.hasPrefix("reach=") }) {
                    targets.reach[id] = reachPart == "reach=1"
                }
            }
        default: break
        }
    }
    return targets
}

func waitFor(_ seconds: Double, _ predicate: () -> Bool) -> Bool {
    let deadline = Date().addingTimeInterval(seconds)
    while Date() < deadline {
        if predicate() { return true }
        sleepMs(20)
    }
    return predicate()
}

func logOffset(_ path: String) -> UInt64 {
    let attrs = try? FileManager.default.attributesOfItem(atPath: path)
    return (attrs?[.size] as? NSNumber)?.uint64Value ?? 0
}

func newLogLines(_ path: String, from offset: UInt64) -> String {
    guard let handle = FileHandle(forReadingAtPath: path) else { return "" }
    defer { try? handle.close() }
    try? handle.seek(toOffset: offset)
    let data = handle.readDataToEndOfFile()
    return String(data: data, encoding: .utf8) ?? ""
}

func logTime(_ line: String) -> UInt64? {
    guard let range = line.range(of: "t=") else { return nil }
    let rest = line[range.upperBound...]
    let digits = rest.prefix(while: { $0.isNumber })
    return UInt64(digits)
}

func nowMs() -> UInt64 {
    UInt64(Date().timeIntervalSince1970 * 1000)
}

func sha256(_ path: String) -> String? {
    let hash = Process()
    hash.executableURL = URL(fileURLWithPath: "/usr/bin/shasum")
    hash.arguments = ["-a", "256", path]
    let out = Pipe()
    hash.standardOutput = out
    do {
        try hash.run()
    } catch {
        return nil
    }
    hash.waitUntilExit()
    guard hash.terminationStatus == 0 else { return nil }
    let data = out.fileHandleForReading.readDataToEndOfFile()
    return String(data: data, encoding: .utf8)?
        .split(separator: " ").first.map(String.init)
}

/// Settings must open at the bottom-left of the screen's visible frame (user rule).
func isBottomLeft(_ rect: CGRect) -> Bool {
    let screen = NSScreen.screens.first { $0.visibleFrame.intersects(rect) } ?? NSScreen.main
    guard let visible = screen?.visibleFrame else { return false }
    return abs(rect.minX - visible.minX) <= 2 && abs(rect.minY - visible.minY) <= 2
}

/// Two reads of the same non-nil frame. A moving spring never matches, so this is the
/// animation-stopped signal; a missing frame never counts as settled.
func sameFrame(_ first: CGRect?, _ second: CGRect?) -> Bool {
    guard let first, let second else { return false }
    return first == second
}

/// Poll until two consecutive reads return the same frame, unchanged for `stable` seconds, or
/// the cap elapses. The cap is always the old fixed wait, so a slow animation keeps exactly its
/// old window. FAST-135 item 20: the gear needs the final frame unchanged for 0.5 s.
func waitForStableFrame(_ seconds: Double, stable: Double = 0.5,
                        _ probe: () -> CGRect?) -> CGRect? {
    let deadline = Date().addingTimeInterval(seconds)
    var previous = probe()
    var unchangedSince = Date()
    while Date() < deadline {
        sleepMs(60)
        let current = probe()
        if sameFrame(previous, current) {
            if Date().timeIntervalSince(unchangedSince) >= stable { return current }
        } else {
            previous = current
            unchangedSince = Date()
        }
    }
    return nil
}

/// One sidebar switch is committed when the product log names this row. The trailing space is
/// part of the match: `row=1 ` must not accept `row=12`.
func rowCommitted(_ text: String, row: Int) -> Bool {
    text.split(separator: "\n").contains {
        $0.contains("code=settings.sidebar_select") && $0.contains("row=\(row) ")
    }
}

struct GateArguments {
    var approval = ""
    var runs = 10
    var reportPath: String?
}

/// Pure parse of `--user-approved-away T [--runs N] [--report-out F]` plus the legacy bare `N`
/// positional. Never guesses: an unknown option or a bad value is an error, so a typo cannot
/// silently run a different count or write the wrong report path.
func parseGateArguments(_ arguments: [String]) -> (GateArguments?, String?) {
    var parsed = GateArguments()
    var index = 1
    var sawRuns = false
    while index < arguments.count {
        let argument = arguments[index]
        switch argument {
        case "--user-approved-away":
            guard index + 1 < arguments.count else { return (nil, "approval=missing-token") }
            parsed.approval = arguments[index + 1]
            index += 2
        case "--runs":
            guard index + 1 < arguments.count, let value = Int(arguments[index + 1]),
                  value >= 0 else { return (nil, "runs=invalid") }
            parsed.runs = value
            sawRuns = true
            index += 2
        case "--report-out":
            guard index + 1 < arguments.count else { return (nil, "report_out=missing") }
            let path = arguments[index + 1]
            guard path.hasPrefix("/") else {
                return (nil, "report_out=relative value=\(path)")
            }
            parsed.reportPath = path
            index += 2
        default:
            guard !sawRuns, let value = Int(argument), value >= 0 else {
                return (nil, "argument=unexpected value=\(argument)")
            }
            parsed.runs = value
            sawRuns = true
            index += 1
        }
    }
    guard !parsed.approval.isEmpty, !parsed.approval.hasPrefix("--") else {
        return (nil, "approval=missing")
    }
    return (parsed, nil)
}

/// Wall time of one round and its parts. Date only, no events.
struct Stopwatch {
    let start = Date()
    private var last = Date()
    private(set) var parts: [String] = []
    init() {}
    mutating func lap(_ name: String) {
        let now = Date()
        let ms = Int((now.timeIntervalSince(last) * 1000).rounded())
        parts.append("\(name):\(ms)")
        last = now
    }
    var totalMs: Int { Int((Date().timeIntervalSince(start) * 1000).rounded()) }
    var text: String { parts.joined(separator: ",") }
}

func timingLine(run: Int, cold: Bool, result: String, watch: Stopwatch) -> String {
    "REAL round_timing run=\(run) mode=\(cold ? "cold" : "warm") result=\(result) total_ms=\(watch.totalMs) parts=\(watch.text)"
}

// REG-T156-1 pure fixtures: the recorded before/after lists from run
// 20261207T124727.406340Z-away, plus every change the cursor exception must never swallow.
// This function reads no window and posts no event; `--reg-t156-fixtures` exits after it.
func runFixtures() -> Int32 {
    let cursorLevel = Int(CGWindowLevelForKey(.cursorWindow))
    var failed = 0
    func check(_ name: String, _ passed: Bool) {
        print("REAL_FIXTURE \(name)=\(passed ? "pass" : "fail")")
        if !passed { failed += 1 }
    }
    func record(_ id: Int, ownerPID: pid_t = 501, windowServer: Bool = false,
                layer: Int, onscreen: Bool = true, bounds: String) -> WindowRecord {
        WindowRecord(number: id, ownerPID: ownerPID, ownerIsWindowServer: windowServer,
                     layer: layer, onscreen: onscreen, bounds: bounds)
    }
    func map(_ records: [WindowRecord]) -> [Int: UserWindow] {
        userWindowMap(from: records, ours: [], cursorLevel: cursorLevel)
    }
    func diff(_ before: [WindowRecord], _ after: [WindowRecord])
        -> (closed: [Int], moved: [Int], added: [Int], onscreen: [Int]) {
        diffUserWindows(before: map(before), after: map(after))
    }
    func quiet(_ d: (closed: [Int], moved: [Int], added: [Int], onscreen: [Int])) -> Bool {
        d.closed.isEmpty && d.moved.isEmpty && d.added.isEmpty && d.onscreen.isEmpty
    }

    // The recorded run: the only change is WindowServer's 28x40 cursor window id 2 at the cursor
    // level hiding after the run. The cursor is at 451,611 before and gone after. 411 is the
    // host's WindowServer pid; only the classified flag decides, never the pid or the shape.
    let recorded = [
        record(2, ownerPID: 411, windowServer: true, layer: cursorLevel,
               bounds: "451.0,611.0,28.0,40.0"),
        record(67, ownerPID: 658, layer: -2147483601, bounds: "8.0,39.0,180.0,180.0"),
        record(45632, ownerPID: 1066, layer: 24, bounds: "0.0,0.0,1800.0,1169.0"),
        record(107258, ownerPID: 1646, layer: 24, bounds: "0.0,0.0,1800.0,39.0"),
    ]
    let recordedAfter = Array(recorded.dropFirst())
    let recordedDiff = diff(recorded, recordedAfter)
    print("REAL_FIXTURE recorded_diff closed=\(recordedDiff.closed) moved=\(recordedDiff.moved) added=\(recordedDiff.added)")
    check("recorded_cursor_hidden_is_quiet", quiet(recordedDiff))
    check("recorded_cursor_excluded", map(recorded)[2] == nil && map(recordedAfter)[2] == nil)
    check("recorded_user_windows_kept", map(recorded).keys.sorted() == [67, 45632, 107258])

    // The cursor may also move or be renumbered between the two reads; neither is user input.
    check("moved_cursor_is_quiet",
          quiet(diff([recorded[0]],
                     [record(2, ownerPID: 411, windowServer: true, layer: cursorLevel,
                             bounds: "600.0,500.0,28.0,40.0")])))
    check("renumbered_cursor_is_quiet",
          quiet(diff([recorded[0]],
                     [record(3, ownerPID: 411, windowServer: true, layer: cursorLevel,
                             bounds: "451.0,611.0,28.0,40.0")])))

    // Everything else still aborts, at any level.
    let normal = Array(recorded.dropFirst())
    check("closed_normal_window_aborts",
          diff(normal, normal.filter { $0.number != 45632 }).closed == [45632])
    var moved = normal
    moved[0] = record(67, ownerPID: 658, layer: -2147483601, bounds: "28.0,39.0,180.0,180.0")
    check("moved_normal_window_aborts", diff(normal, moved).moved == [67])
    check("added_normal_window_aborts",
          diff(normal, normal + [record(9001, layer: 0, bounds: "0.0,0.0,10.0,10.0")])
              .added == [9001])
    check("closed_floating_window_aborts",
          diff([record(77, layer: 3, bounds: "100.0,100.0,200.0,200.0")], []).closed == [77])

    // The exception is the owner plus the level, never the id or the size: a user window at the
    // cursor level, or one shaped and numbered like the cursor, is still compared.
    check("closed_cursor_level_user_window_aborts",
          diff([record(2, ownerPID: 501, layer: cursorLevel,
                       bounds: "451.0,611.0,28.0,40.0")], []).closed == [2])
    check("same_id_and_size_is_still_a_user_window",
          diff([record(2, ownerPID: 501, layer: 0,
                       bounds: "451.0,611.0,28.0,40.0")], []).closed == [2])
    check("closed_windowserver_non_cursor_aborts",
          diff([record(88, ownerPID: 411, windowServer: true, layer: 24,
                       bounds: "0.0,0.0,1800.0,1169.0")], []).closed == [88])

    // FAST-135: argument parsing is pure so a typo cannot run a different count or write the
    // wrong report path. The legacy bare positional stays supported; the default is 10 rounds.
    let legacyArgs = parseGateArguments(["gate", "--user-approved-away", "tok", "10"])
    check("args_legacy_positional",
          legacyArgs.0?.approval == "tok" && legacyArgs.0?.runs == 10
              && legacyArgs.0?.reportPath == nil && legacyArgs.1 == nil)
    let flagArgs = parseGateArguments(["gate", "--user-approved-away", "tok", "--runs", "3",
                                       "--report-out", "/tmp/opencode/r.txt"])
    check("args_runs_and_report",
          flagArgs.0?.runs == 3 && flagArgs.0?.reportPath == "/tmp/opencode/r.txt"
              && flagArgs.1 == nil)
    let defaultArgs = parseGateArguments(["gate", "--user-approved-away", "tok"])
    check("args_default_runs_is_ten", defaultArgs.0?.runs == 10 && defaultArgs.1 == nil)
    check("args_missing_approval", parseGateArguments(["gate"]).0 == nil)
    check("args_relative_report_rejected",
          parseGateArguments(["gate", "--user-approved-away", "tok",
                              "--report-out", "rel.txt"]).0 == nil)
    check("args_bad_runs_rejected",
          parseGateArguments(["gate", "--user-approved-away", "tok", "--runs", "x"]).0 == nil)
    check("args_unknown_option_rejected",
          parseGateArguments(["gate", "--user-approved-away", "tok", "--bogus"]).0 == nil)

    // The recorded line names row 1; a row=12 line must not satisfy row 1.
    check("row_committed_matches_own_row",
          rowCommitted("t=1796647914385 lvl=debug code=settings.sidebar_select row=1 suppress=false key=true",
                       row: 1))
    check("row_committed_rejects_other_row",
          !rowCommitted("t=1796647914385 lvl=debug code=settings.sidebar_select row=12 suppress=false key=true",
                        row: 1))
    check("row_committed_needs_the_select_code",
          !rowCommitted("t=1 lvl=debug code=settings.sidebar_other row=1 ", row: 1))

    // Two equal frames are the animation-stopped signal; a moving or missing panel is not.
    check("same_frame_accepts_equal",
          sameFrame(CGRect(x: 560, y: 0, width: 680, height: 220),
                    CGRect(x: 560, y: 0, width: 680, height: 220)))
    check("same_frame_rejects_moving",
          !sameFrame(CGRect(x: 560, y: 0, width: 680, height: 220),
                     CGRect(x: 560, y: 0, width: 680, height: 200)))
    check("same_frame_rejects_missing",
          !sameFrame(nil, CGRect(x: 560, y: 0, width: 680, height: 220)))

    // FAST-135 item 20: the gear's final frame must stay unchanged for 0.5 s, not two 60 ms
    // reads. A probe that returns one frame measures the stability window.
    let stableFrame = CGRect(x: 0, y: 0, width: 680, height: 220)
    let stableStart = Date()
    let settled = waitForStableFrame(2.5, stable: 0.5, { stableFrame })
    let stableElapsed = Date().timeIntervalSince(stableStart)
    check("stable_frame_needs_half_a_second",
          (settled.map { $0 == stableFrame } ?? false) && stableElapsed >= 0.45)

    // A TERM between down and up must find the press tracked, and an ended press released.
    var pressState = PressState()
    let idlePress = pressState.isDown
    pressState.began()
    let beganPress = pressState.isDown
    pressState.ended()
    check("press_state_tracks_down_and_up",
          !idlePress && beganPress && !pressState.isDown)

    print("REAL_FIXTURE summary failures=\(failed) cursor_level=\(cursorLevel)")
    return failed == 0 ? 0 : 1
}

// ---------------------------------------------------------------------------------------------

let home = NSHomeDirectory()
let productionDataDir = "\(home)/Library/Application Support/Glance"
let dataRootEnv = ProcessInfo.processInfo.environment["GLANCE_DATA_DIR"] ?? ""
if dataRootEnv.isEmpty {
    print("PREFLIGHT_FAILED data_root=missing; set GLANCE_DATA_DIR to a fresh temporary directory")
    exit(64)
}
if !dataRootEnv.hasPrefix("/") {
    print("PREFLIGHT_FAILED data_root=relative value=\(dataRootEnv)")
    exit(64)
}
let dataRootURL = URL(fileURLWithPath: dataRootEnv)
let resolvedDataRoot = dataRootURL.resolvingSymlinksInPath().path
let resolvedProduction = URL(fileURLWithPath: productionDataDir).resolvingSymlinksInPath().path
if resolvedDataRoot == resolvedProduction || resolvedDataRoot.hasPrefix(resolvedProduction + "/") {
    print("PREFLIGHT_FAILED data_root=production value=\(dataRootEnv)")
    exit(64)
}
try? FileManager.default.createDirectory(
    atPath: "\(dataRootEnv)/Logs",
    withIntermediateDirectories: true
)
print("REAL data_root=\(dataRootEnv) production=\(productionDataDir) isolated=true")
// The one product diagnostic log (glance_core::diag); Settings events carry
// code=settings.* and the fields the checks below read.
let logPath = "\(dataRootEnv)/Logs/Glance.log"
let targetsPath = "\(dataRootEnv)/Logs/GlanceDev-targets.log"
let env = ProcessInfo.processInfo.environment
let devApp: String
if let value = env["GLANCE_REAL_INPUT_APP"], !value.isEmpty {
    devApp = value
} else {
    print("PREFLIGHT_FAILED GLANCE_REAL_INPUT_APP=missing; the fixed .dev app path is required")
    exit(64)
}
let devBundle = env["GLANCE_REAL_INPUT_BUNDLE_ID"] ?? "com.heyimteee.glance.dev"
let peerApp: String
if let value = env["GLANCE_REAL_INPUT_PEER_APP"], !value.isEmpty {
    peerApp = value
} else {
    print("PREFLIGHT_FAILED GLANCE_REAL_INPUT_PEER_APP=missing; the repo peer path is required")
    exit(64)
}
let peerBundle = "com.heyimteee.glance.dev.peer"
let peerOut = scratch + "/glance-real-input-peer.json"
let peerKeyOut = scratch + "/glance-real-input-peer-keys.json"
let expectedBuildId = env["GLANCE_REAL_INPUT_BUILD_ID"] ?? ""
let defaultReportPath = scratch + "/glance-real-input-report.txt"
let (gateArguments, argumentError) = parseGateArguments(CommandLine.arguments)
guard let parsedGateArguments = gateArguments else {
    print("PREFLIGHT_FAILED \(argumentError ?? "arguments=invalid"); real input requires --user-approved-away <token> [--runs N] [--report-out F]")
    exit(64)
}
let runs = parsedGateArguments.runs
let reportPath = parsedGateArguments.reportPath ?? defaultReportPath
// A previous report must not be mistaken for this run's evidence.
if FileManager.default.fileExists(atPath: reportPath),
   (try? FileManager.default.removeItem(atPath: reportPath)) == nil {
    print("PREFLIGHT_FAILED report_out=stale_remove_failed path=\(reportPath)")
    exit(64)
}
let reportDirectory = URL(fileURLWithPath: reportPath).deletingLastPathComponent().path
if !FileManager.default.isWritableFile(atPath: reportDirectory) {
    print("PREFLIGHT_FAILED report_out=unwritable dir=\(reportDirectory)")
    exit(64)
}

if expectedBuildId.isEmpty {
    print("PREFLIGHT_FAILED build_id=missing; run scripts/gate-settings.sh --real-input so the driver certifies the binary just built")
    exit(64)
}
if !FileManager.default.fileExists(atPath: devApp) {
    print("PREFLIGHT_FAILED app=missing path=\(devApp)")
    exit(64)
}
print("REAL build app=\(devApp) bundle=\(devBundle) expected_build_id=\(expectedBuildId)")

var baselineFrontPID: pid_t?
var peerPID: pid_t?
var peerOrigin: CGPoint?
var settingsOrigin: CGPoint?
var userWindowsAtStart: [Int: UserWindow] = [:]
var userTextEditPIDs: [pid_t] = []
var userTextEditWindows: [Int: UserWindow] = [:]
var didRestore = false
var expectedCursor: CGPoint?

if stageHost {
    print("REAL preflight stage_input=serve (Stage host; no PostEvent grant used)")
} else if !CGPreflightPostEventAccess() {
    print("PREFLIGHT_FAILED post_event_access=false binary=\(CommandLine.arguments[0])")
    print("Grant Accessibility/PostEvent permission to the exact binary above, then re-run.")
    exit(2)
}
let cursor = CGEvent(source: nil)?.location ?? .zero
print("REAL preflight post_event_access=\(!stageHost) cursor=\(cursor.x),\(cursor.y)")
if stageHost {
    // Connect now, before the app launches and before any coordinate is read: a Screen Sharing
    // connection adds its own menu-bar item, which shifts every status item to its left. The
    // one connection then stays open for the whole run, so the menu bar layout cannot change.
    stageSend("move \(stagePoint(cursor))")
    print("REAL stage_input connected (menu bar layout settled before launch)")
}

let userGlanceWasRunning = running("com.heyimteee.glance") != nil
let heliumWasRunning = running("net.imput.helium") != nil

func appRunning(_ pid: pid_t) -> Bool {
    NSRunningApplication(processIdentifier: pid)?.isTerminated == false
}

func windowList() -> [[String: Any]] {
    (CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]) ?? []
}

/// The executable path is the process identity the window list cannot forge. The owner name is
/// display text; a process can present any name, so it is not used for classification.
func processIsWindowServer(_ pid: pid_t) -> Bool {
    // 4 * MAXPATHLEN: proc_pidpath's documented maximum output buffer.
    var buffer = [CChar](repeating: 0, count: 4096)
    let length = proc_pidpath(pid, &buffer, UInt32(buffer.count))
    guard length > 0 else { return false }
    return URL(fileURLWithPath: String(cString: buffer)).lastPathComponent == "WindowServer"
}

/// One window as read from the window list, with the owner already classified.
struct WindowRecord: Equatable {
    let number: Int
    let ownerPID: pid_t
    let ownerIsWindowServer: Bool
    let layer: Int
    let onscreen: Bool
    let bounds: String
}

/// REG-T156-1: the WindowServer's cursor is a window at the cursor window level. It hides by
/// itself and is not a user window, so it must not take part in the user-window comparison.
/// Identity is what the window is (owner and level), never its id or size.
func isSystemCursorWindow(ownerIsWindowServer: Bool, layer: Int, cursorLevel: Int) -> Bool {
    ownerIsWindowServer && layer == cursorLevel
}

struct UserWindow: Equatable {
    let bounds: String
    let onscreen: Bool
    let layer: Int
}

/// User-owned windows keyed by the stable window-server id. Offscreen/Space changes keep
/// the id, so they are evidence rather than a failure; a missing id means the window closed.
func userWindowMap(_ pids: [pid_t]) -> [Int: UserWindow] {
    var out: [Int: UserWindow] = [:]
    for window in windowList() {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, pids.contains(owner),
              let number = window[kCGWindowNumber as String] as? Int,
              let layer = window[kCGWindowLayer as String] as? Int,
              let on = window[kCGWindowIsOnscreen as String] as? Bool,
              let b = window[kCGWindowBounds as String] as? [String: Any],
              let x = b["X"] as? Double, let y = b["Y"] as? Double,
              let w = b["Width"] as? Double, let h = b["Height"] as? Double else { continue }
        out[number] = UserWindow(bounds: "\(x),\(y),\(w),\(h)", onscreen: on, layer: layer)
    }
    return out
}

func windowSummary(_ map: [Int: UserWindow]) -> String {
    map.keys.sorted().map { id in
        let w = map[id]!
        return "\(id):\(w.bounds):on=\(w.onscreen):layer=\(w.layer)"
    }.joined(separator: ",")
}

/// Build the compared map from records. Ours and the system cursor are the only exclusions;
/// every other window, at any level, stays in the comparison.
func userWindowMap(from records: [WindowRecord], ours: [pid_t],
                   cursorLevel: Int) -> [Int: UserWindow] {
    var out: [Int: UserWindow] = [:]
    for record in records {
        guard !ours.contains(record.ownerPID),
              !isSystemCursorWindow(ownerIsWindowServer: record.ownerIsWindowServer,
                                    layer: record.layer, cursorLevel: cursorLevel) else { continue }
        out[record.number] = UserWindow(bounds: record.bounds, onscreen: record.onscreen,
                                        layer: record.layer)
    }
    return out
}

func diffUserWindows(before: [Int: UserWindow], after: [Int: UserWindow])
    -> (closed: [Int], moved: [Int], added: [Int], onscreen: [Int]) {
    var closed: [Int] = [], moved: [Int] = [], added: [Int] = [], onscreen: [Int] = []
    for (id, b) in before {
        guard let a = after[id] else { closed.append(id); continue }
        if a.bounds != b.bounds { moved.append(id) }
        else if a.onscreen != b.onscreen { onscreen.append(id) }
    }
    for id in after.keys where before[id] == nil { added.append(id) }
    return (closed.sorted(), moved.sorted(), added.sorted(), onscreen.sorted())
}


func allUserWindowMap() -> [Int: UserWindow] {
    let ours = [running(devBundle)?.processIdentifier, peerPID].compactMap { $0 }
    var records: [WindowRecord] = []
    for window in windowList() {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t,
              let number = window[kCGWindowNumber as String] as? Int,
              let layer = window[kCGWindowLayer as String] as? Int,
              let on = window[kCGWindowIsOnscreen as String] as? Bool,
              let b = window[kCGWindowBounds as String] as? [String: Any],
              let x = b["X"] as? Double, let y = b["Y"] as? Double,
              let w = b["Width"] as? Double, let h = b["Height"] as? Double else { continue }
        // On a Stage host our own stage-input connection puts up Screen Sharing's indicator
        // (SSMenuAgent's "screen is being controlled" popover), which then closes by itself.
        // It is not a user window there; on the console it is never ignored.
        if stageHost, (window[kCGWindowOwnerName as String] as? String) == "SSMenuAgent" { continue }
        records.append(WindowRecord(number: number, ownerPID: owner,
                                    ownerIsWindowServer: processIsWindowServer(owner),
                                    layer: layer, onscreen: on,
                                    bounds: "\(x),\(y),\(w),\(h)"))
    }
    return userWindowMap(from: records, ours: ours,
                         cursorLevel: Int(CGWindowLevelForKey(.cursorWindow)))
}

func restore() {
    if didRestore { return }
    didRestore = true
    restoring = true
    defer { restoring = false }
    // A signal can arrive between a posted down and its up; release first, while the test app
    // is still alive to receive the up, then quit the apps.
    releaseHeldInput()
    // Exit paths bypass Swift's top-level `defer`, so every post-launch abort calls restore
    // explicitly. Terminate by bundle id as well: a peer whose pid was never recorded must not
    // survive a failed launch handshake.
    for peer in NSRunningApplication.runningApplications(withBundleIdentifier: peerBundle) {
        terminate(peer, label: "Glance peer")
    }
    if let pid = peerPID, let app = NSRunningApplication(processIdentifier: pid) {
        terminate(app, label: "Glance peer")
    }
    if let dev = running(devBundle) {
        terminate(dev, label: "Glance Dev")
    }
    // If the user moved the cursor after our last post, they are back. Do not warp it back
    // over their movement; release held input and leave the pointer where the user left it.
    let current = CGEvent(source: nil)?.location ?? .zero
    let userReturned: Bool = {
        guard let expected = expectedCursor else { return false }
        let dx = current.x - expected.x
        let dy = current.y - expected.y
        return (dx * dx + dy * dy).squareRoot() > 3
    }()
    if userReturned {
        print("REAL user_returned cursor=\(current.x),\(current.y) expected=\(expectedCursor?.x ?? 0),\(expectedCursor?.y ?? 0); releasing held input only")
    } else if stageHost {
        stageSend("move \(stagePoint(cursor))", fatal: false)
        stageInputSession?.close()
        stageInputSession = nil
    } else if ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_ABOVE_USER"] == "1" {
        CGWarpMouseCursorPosition(cursor)
    } else {
        if let event = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                               mouseCursorPosition: cursor, mouseButton: .left) {
            event.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
            event.post(tap: .cghidEventTap)
        }
    }
    sleepMs(400)
    let nowCursor = CGEvent(source: nil)?.location ?? .zero
    let userRunning = userTextEditPIDs.allSatisfy { appRunning($0) }
    var baselineNow = NSWorkspace.shared.frontmostApplication?.processIdentifier
    let settle = Date().addingTimeInterval(10.0)
    while Date() < settle {
        let peerGone = peerPID.map { NSRunningApplication(processIdentifier: $0)?.isTerminated != false } ?? true
        let devGone = running(devBundle) == nil
        baselineNow = NSWorkspace.shared.frontmostApplication?.processIdentifier
        if peerGone && devGone && (baselineFrontPID == nil || baselineNow == baselineFrontPID) {
            break
        }
        sleepMs(50)
    }
    // The gate process itself keeps the terminated test app as NSWorkspace's front until this
    // process exits (verified: Discord returns as front immediately after the gate exits). The
    // safety condition here is that the baseline app is still running and no user window moved.
    let baselineRunning = baselineFrontPID.map { appRunning($0) } ?? true
    let after = allUserWindowMap()
    let diff = diffUserWindows(before: userWindowsAtStart, after: after)
    let windowsOK = diff.closed.isEmpty && diff.moved.isEmpty && diff.added.isEmpty
    let userOK = userRunning && windowsOK && baselineRunning
    let glance = running("com.heyimteee.glance")
    let discord = running("com.hnc.Discord")
    let helium = running("net.imput.helium")
    print("REAL user_windows before=\(windowSummary(userWindowsAtStart)) after=\(windowSummary(after)) closed=\(diff.closed) moved=\(diff.moved) added=\(diff.added) onscreen_changed=\(diff.onscreen)")
    print("REAL restored cursor=\(cursor.x),\(cursor.y) cursor_now=\(nowCursor.x),\(nowCursor.y) user_textedit_pids=\(userTextEditPIDs) user_running=\(userRunning) user_windows_unchanged=\(windowsOK) closed=\(diff.closed) moved=\(diff.moved) added=\(diff.added) baseline_front_pid=\(baselineFrontPID ?? 0) baseline_now=\(baselineNow ?? 0) baseline_running=\(baselineRunning) user_ok=\(userOK) textedit_user_running=\(running("com.apple.TextEdit") != nil) dev=\(running(devBundle) != nil) user_glance=\(glance != nil) discord=\(discord != nil) helium=\(helium != nil)")
}

defer { restore() }

func launchDev() -> Bool {
    if let dev = running(devBundle) {
        terminate(dev, label: "Glance Dev (stale)")
    }
    try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
    guard let bundle = Bundle(path: devApp), let executable = bundle.executableURL else {
        print("REAL ABORT dev_bundle_unreadable \(devApp)")
        return false
    }
    let open = Process()
    open.executableURL = executable
    open.arguments = ["--glance-harness=real-input"]
    var environment = ProcessInfo.processInfo.environment
    environment["GLANCE_DATA_DIR"] = dataRootEnv
    // Raised mapping in the injected dylib owns the level; the app-level override would change
    // the intended 3/0 semantics the calibration asserts.
    environment.removeValue(forKey: "GLANCE_SETTINGS_ABOVE_DISCORD")
    if let settingsOrigin {
        environment["GLANCE_SETTINGS_ORIGIN"] =
            "\(settingsOrigin.x),\(settingsOrigin.y)"
    }
    if let dylib = ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_DYLIB"], !dylib.isEmpty {
        environment["DYLD_INSERT_LIBRARIES"] = dylib
        environment["GLANCE_VPOINTER_LOG"] = scratch + "/glance-real-vp.jsonl"
        try? "".write(toFile: scratch + "/glance-real-vp.jsonl", atomically: true,
                      encoding: .utf8)
        environment["GLANCE_RAISED"] = "1"
        environment["GLANCE_RAISED_BASE"] = "\(calibrationBase)"
        environment["GLANCE_VLEVELONLY"] = "1"
        environment["GLANCE_VFOCUS"] = "0"
        environment["GLANCE_VTRACK"] = "0"
        environment["GLANCE_VMONITORS"] = "0"
    }
    open.environment = environment
    try? open.run()
    let launched = waitFor(6.0) { running(devBundle) != nil }
    if launched {
        let executable = running(devBundle)?.executableURL?.path
        let actual = executable.flatMap(sha256)
        if actual != expectedBuildId {
            print("REAL build_id=FAIL expected=\(expectedBuildId) actual=\(actual ?? "nil") path=\(executable ?? "nil")")
            return false
        }
        print("REAL build_id=OK id=\(expectedBuildId) path=\(executable ?? "nil")")
    }
    let status = waitFor(8.0) { read(targetsPath).contains("status ") }
    return launched && status
}

func peerKeyState() -> (keys: Int, active: Bool, key: Bool)? {
    guard let data = FileManager.default.contents(atPath: peerKeyOut),
          let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
          let keys = object["keys"] as? Int,
          let active = object["active"] as? Bool,
          let key = object["key"] as? Bool else {
        return nil
    }
    return (keys, active, key)
}

func menuSettings() -> Bool {
    statusRect = parseTargets(read(targetsPath)).status ?? statusRect
    guard let raw = statusRect else { return false }
    let point = CGPoint(x: raw.midX, y: raw.midY)
    click(point)
    // FAST-135 item 20: the Up keys need the status menu open; keep the old fixed 350 ms so a
    // menu that opens late or closes early has exactly the old window before the first key.
    sleepMs(350)
    // Select from the fixed bottom of the menu: Up -> Quit, Up -> Memory Monitor, Up ->
    // Settings…, Return. A top-down Down count drifted once the first-run items changed.
    for _ in 0..<3 {
        key(126) // Up
    }
    lastMenuReturnMs = nowMs()
    key(36) // Return
    let opened = waitFor(6.0) { read(targetsPath).contains("window ") }
    // Do not wait for the menu's closing animation: a menu-opened non-activating panel is
    // ordered out ~2.5 s after opening unless the user interacts. The first row click keys it
    // (WS ownership is re-verified immediately before that click).
    let menuSettled = !devMenuWindowPresent()
    print("REAL menu_keys=up3-return opened=\(opened) menu_settled=\(menuSettled) status=\(raw)")
    return opened
}

func clickControl(_ id: String, targets: Targets) -> Bool {
    guard let rect = targets.controls[id] else {
        print("REAL click ctl=\(id) missing")
        return false
    }
    let point = CGPoint(x: rect.midX, y: rect.midY)
    print("REAL click ctl=\(id) rect=\(rect) point=\(point)")
    click(point)
    return true
}

func lastHash(in text: String) -> String {
    let line = text.split(separator: "\n").last { $0.contains("hash=") }.map(String.init) ?? ""
    guard let range = line.range(of: "hash=") else { return "" }
    return String(line[range.upperBound...].prefix(while: { $0.isNumber }))
}

func lastLevel(in text: String) -> Int? {
    let lines = text.split(separator: "\n").filter { $0.contains("level=") }
    guard let line = lines.last, let range = line.range(of: "level=") else { return nil }
    return Int(line[range.upperBound...].prefix(while: { $0.isNumber }))
}

func readLevelForSegment(_ segment: String, window: Int, raised: Bool) -> Int? {
    if raised { return lastIntendedLevel(window: window) }
    return lastLevel(in: segment)
}

func lastIntendedLevel(window: Int) -> Int? {
    guard window > 0,
          let text = try? String(contentsOfFile: scratch + "/glance-real-vp.jsonl",
                                 encoding: .utf8) else { return nil }
    var result: Int?
    for line in text.split(separator: "\n") where line.contains("raised_level") {
        guard let data = line.data(using: .utf8),
              let raw = try? JSONSerialization.jsonObject(with: data),
              let object = raw as? [String: Any],
              let wid = object["window"] as? Int, wid == window,
              let intended = object["intended"] as? Int else { continue }
        result = intended
    }
    return result
}

func devMenuWindowPresent() -> Bool {
    guard let dev = running(devBundle) else { return false }
    let info = (CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    for window in info {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t,
              owner == dev.processIdentifier,
              let layer = window[kCGWindowLayer as String] as? Int, layer >= 100 else { continue }
        return true
    }
    return false
}

func describeWindow(_ wid: Int) -> String {
    let info = (CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(wid))
                as? [[String: Any]]) ?? []
    guard let window = info.first else { return "missing" }
    return "layer=\(window[kCGWindowLayer as String] ?? "?") onscreen=\(window[kCGWindowIsOnscreen as String] ?? "?") bounds=\(window[kCGWindowBounds as String] ?? "?")"
}

func windowNumber(of pid: pid_t, minHeight: Double = 30) -> Int? {
    let info = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    var best: (number: Int, area: CGFloat)?
    for window in info {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner == pid,
              let number = window[kCGWindowNumber as String] as? Int,
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double,
              h >= minHeight, h <= 600, w >= 500 else { continue }
        let area = CGFloat(w * h)
        if best == nil || area > best!.area { best = (number, area) }
    }
    return best?.number
}

func windowOnscreen(_ wid: Int) -> Bool {
    let info = (CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    for window in info where (window[kCGWindowNumber as String] as? Int) == wid {
        return (window[kCGWindowIsOnscreen as String] as? NSNumber)?.boolValue ?? false
    }
    return false
}

func wsOrderIndex(_ wid: Int) -> Int? {
    let info = (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                           kCGNullWindowID) as? [[String: Any]]) ?? []
    for (index, window) in info.enumerated() {
        if (window[kCGWindowNumber as String] as? Int) == wid { return index }
    }
    return nil
}

func windowRect(of pid: pid_t, minHeight: Double = 30) -> CGRect? {
    let options: CGWindowListOption = [.optionAll, .excludeDesktopElements]
    let info = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
    var best: CGRect?
    for window in info {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner == pid,

              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let x = bounds["X"] as? Double, let y = bounds["Y"] as? Double,
              let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double,
              h >= minHeight, h <= 600, w >= 500 else { continue }
        let rect = CGRect(x: x, y: screenHeight - y - h, width: w, height: h)
        if best == nil || rect.width * rect.height > best!.width * best!.height {
            best = rect
        }
    }
    return best
}

func levelTransition(targets: Targets) -> Bool {
    guard let window = targets.window, let peerPID, let settingsWID = targets.windowNumber,
          let devPID = running(devBundle)?.processIdentifier else {
        print("REAL level_guard window=\(String(describing: targets.window)) peer=\(String(describing: peerPID)) wid=\(String(describing: targets.windowNumber))")
        return false
    }
    let raised = ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_ABOVE_USER"] == "1"
    let readLevel = { raised ? lastIntendedLevel(window: settingsWID)
                              : lastLevel(in: read(logPath)) }
    guard waitFor(1.5, { readLevel() == 3 }) else {
        print("REAL level_before=\(String(describing: readLevel())) expected=3 raised=\(raised) window=\(settingsWID) key=\(read(logPath).contains("key_window=1"))")
        return false
    }
    print("REAL level_before=3 raised=\(raised) window=\(settingsWID)")
    guard let peer = windowRect(of: peerPID) else { return false }
    // Click OUR repo-owned peer window: Settings must resign key and drop to normal level.
    let peerPoint = CGPoint(x: peer.maxX - 20, y: peer.maxY - 20)
    let peerAnswer = wsAnswer(quartz(peerPoint))
    print("REAL level_peer_owner pid=\(peerAnswer.pid) wid=\(peerAnswer.wid) level=\(peerAnswer.level) expected=\(peerPID)")
    guard peerAnswer.pid == peerPID else {
        print("REAL level_peer_guard=FAIL expected=\(peerPID) got=\(peerAnswer.pid)")
        return false
    }
    click(peerPoint)
    // Kept as a fixed 350 ms: the later wait only accepts the level once, so a level that drops
    // to 0 and rises again during this window must still be able to show itself before the
    // read. The two together are the old 1.35 s window (FAST-135).
    sleepMs(350)
    let normal = waitFor(1.0) { readLevel() == 0 }
    print("REAL level_normal=\(normal) window=\(window)")
    var orderOK = false
    if let peerWID = windowNumber(of: peerPID),
       let peerIndex = wsOrderIndex(peerWID),
       let settingsIndex = wsOrderIndex(settingsWID) {
        orderOK = peerIndex < settingsIndex
        print("REAL level_ws_order peer=\(peerWID)@\(peerIndex) settings=\(settingsWID)@\(settingsIndex) ok=\(orderOK)")
    } else {
        print("REAL level_ws_order peer=missing settings=missing ok=false")
    }
    // Click the inert top edge of Settings: it must come forward, become key and float again.
    let settingsPoint = CGPoint(x: window.midX, y: window.maxY - 4)
    let settingsAnswer = wsAnswer(quartz(settingsPoint))
    print("REAL level_settings_owner pid=\(settingsAnswer.pid) wid=\(settingsAnswer.wid) level=\(settingsAnswer.level) expected=\(devPID)")
    guard settingsAnswer.pid == devPID else {
        print("REAL level_settings_guard=FAIL expected=\(devPID) got=\(settingsAnswer.pid)")
        return false
    }
    click(settingsPoint)
    // Kept as a fixed 350 ms for the same reason: the restored wait accepts one moment of
    // level 3 + key, so a transient re-raise must not be the only thing it sees.
    sleepMs(350)
    let restored = waitFor(1.5) { readLevel() == 3 && read(logPath).contains("key_window=1") }
    print("REAL level_restored=\(restored) intended=\(String(describing: readLevel()))")
    let handlerLog = logOffset(logPath)
    var handler = false
    // The auto-switch control is clipped above the window after the page scroll; use the fixed
    // sidebar row (always inside the panel) and verify the WindowServer owner before clicking.
    if restored, let rect = targets.rows[1] ?? targets.controls["auto-switch"] {
        let point = CGPoint(x: rect.midX, y: rect.midY)
        let owner = wsAnswer(quartz(point))
        if owner.pid == devPID {
            let before = lastHash(in: read(logPath))
            click(point)
            _ = waitFor(0.3) { lastHash(in: readState(from: handlerLog)) != before }
            handler = lastHash(in: readState(from: handlerLog)) != before
            // Leave the next run on General; the row is fixed (no scroll dependence).
            if handler, let row0 = targets.rows[0] {
                let p0 = CGPoint(x: row0.midX, y: row0.midY)
                if wsAnswer(quartz(p0)).pid == devPID {
                    let row0Log = logOffset(logPath)
                    click(p0)
                    _ = waitFor(0.2) { rowCommitted(readState(from: row0Log), row: 0) }
                }
            }
        } else {
            print("REAL level_handler_guard owner=\(owner.pid) expected=\(devPID) point=\(point)")
        }
    }
    return normal && orderOK && restored && handler
}

func notchPanel() -> CGRect? {
    guard let dev = running(devBundle) else { return nil }
    let info = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    for window in info {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner == dev.processIdentifier,
              let layer = window[kCGWindowLayer as String] as? Int, layer == 27,
              let bounds = window[kCGWindowBounds as String] as? [String: Any],
              let x = bounds["X"] as? Double, let y = bounds["Y"] as? Double,
              let w = bounds["Width"] as? Double, let h = bounds["Height"] as? Double,
              y <= 40, w >= 600, h >= 100 else { continue }
        return CGRect(x: x, y: y, width: w, height: h)
    }
    return nil
}

func hoverNotch() -> CGRect? {
    let x = NSScreen.screens.first?.frame.midX ?? 900
    for y in [1.0, 2.0, 4.0, 8.0, 26.0, 48.0] {
        // Approach from below: a single jump from another window can skip the enter transition.
        postMouse(.mouseMoved, at: CGPoint(x: x, y: 300))
        sleepMs(80)
        postMouse(.mouseMoved, at: CGPoint(x: x, y: 60))
        sleepMs(80)
        postMouse(.mouseMoved, at: CGPoint(x: x, y: y))
        sleepMs(1600)
        if let panel = notchPanel() {
            return panel
        }
    }
    if let dev = running(devBundle) {
        let info = CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
        var count = 0
        for window in info {
            guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner == dev.processIdentifier else { continue }
            count += 1
            print("REAL gear_win bounds=\(window[kCGWindowBounds as String] ?? "?") layer=\(window[kCGWindowLayer as String] ?? "?") alpha=\(window[kCGWindowAlpha as String] ?? "?") onscreen=\(window[kCGWindowIsOnscreen as String] ?? "?")")
        }
        print("REAL gear_window_count=\(count)")
        if count == 0 {
            // No overlay window: a click at the notch asks the app to recreate/expand it.
            click(CGPoint(x: x, y: 8))
            sleepMs(1200)
            if let panel = notchPanel() {
                return panel
            }
        }
    }
    return nil
}

func fixedGearClick() -> Bool {
    // The notch panel lives in window-server (top-left) coordinates. Use raw quartz events;
    // passing these through the AppKit-flipping click() put the cursor at the bottom edge.
    let x = NSScreen.screens.first?.frame.midX ?? 900
    for attempt in 0..<3 {
        // Stay on the test build's top-edge/notch surface; never sweep over a user window.
        // A continuous sweep along the top edge is a stronger wake than three discrete moves;
        // macOS global mouse monitors occasionally miss synthetic jumps.
        var sweep = x - 200
        while sweep <= x + 200 {
            quartzMove(CGPoint(x: sweep, y: 8))
            sweep += 20
        }
        quartzMove(CGPoint(x: x, y: 8))
        // The grow spring (0.36 s at Balanced, 0.72 s at Calm) has already run while the sweep
        // moved through the band; the final frame unchanged for 0.5 s proves it stopped. The
        // 2.5 s cap is the old fixed wait, so a slow wake keeps its whole window (FAST-135).
        guard let panel = waitForStableFrame(2.5, stable: 0.5, { notchPanel() }) else {
            print("REAL gear_panel=missing attempt=\(attempt)")
            _ = waitFor(0.5) { notchPanel() != nil }
            continue
        }
        print("REAL gear_panel=\(panel) attempt=\(attempt)")
        try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
        // Measured expanded-canvas gear: panel origin + (586, 26).
        quartzClick(CGPoint(x: panel.minX + 586.0, y: panel.minY + 26))
        if waitFor(2.5, { read(targetsPath).contains("window ") }) {
            return true
        }
        print("REAL gear_miss attempt=\(attempt)")
    }
    return false
}

func notchGearClick() -> Bool {
    let alive = running(devBundle) != nil
    print("REAL gear_dev_alive=\(alive) gear_blind=\(CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements], kCGNullWindowID).map { ($0 as? [[String: Any]])?.count ?? -1 } ?? -1)")
    guard alive else { return false }
    return fixedGearClick()
}

func scrollSettingsPage(targets: Targets) {
    guard let window = targets.window else { return }
    let point = CGPoint(x: window.midX + 120, y: window.midY)
    abortIfUserWindow(quartz(point), "scroll", click: false)
    if stageHost {
        // RFB has no pixel wheel: 40 line ticks down cover the same 800 px page scroll.
        stageSend("scroll \(stagePoint(quartz(point))) 40")
        expectedCursor = quartz(point)
        sleepMs(300)
        return
    }
    let source = CGEventSource(stateID: .hidSystemState)
    if let event = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: -800, wheel2: 0, wheel3: 0) {
        event.location = quartz(point)
        event.setIntegerValueField(.eventSourceUserData, value: harnessEventTag)
        event.post(tap: .cghidEventTap)
    }
    // The app rewrites the targets file from its deferred scroll-edge pass. Keep the old fixed
    // 300 ms so a late second write can still land before the caller re-reads (FAST-135 item 20).
    sleepMs(300)
}

func readState(from offset: UInt64) -> String {
    newLogLines(logPath, from: offset)
}

var lastMenuReturnMs: UInt64 = 0
var statusRect: CGRect?
var report: [String] = []

func noteRoundTiming(run: Int, cold: Bool, result: String, watch: Stopwatch) {
    let line = timingLine(run: run, cold: cold, result: result, watch: watch)
    report.append(line)
    print(line)
}

var passKeeps = 0, passTakes = 0, passClick = 0, passRow2 = 0, passRow0 = 0, passSwitch = 0, passPopup = 0, passSpeed = 0, passPreview = 0, passRekey = 0, passTab = 0, passEsc = 0, passGear = 0, passMenu = 0, passFront = 0, passLevel = 0, passReach = 0, passBottomLeft = 0
var popupDirectionDown = true
var openLatencies: [UInt64] = [], clickLatencies: [UInt64] = []
var reachSeen: [String: Bool] = [:]
var framesSeen: Set<String> = []
var lastFrame: String = ""

// Record the user's TextEdit identity/windows. Never touch them.
userTextEditPIDs = NSRunningApplication.runningApplications(withBundleIdentifier: "com.apple.TextEdit").map { $0.processIdentifier }
userTextEditWindows = userWindowMap(userTextEditPIDs)
print("REAL user_textedit_pids=\(userTextEditPIDs) windows=\(windowSummary(userTextEditWindows))")

baselineFrontPID = NSWorkspace.shared.frontmostApplication?.processIdentifier
print("REAL baseline_front_pid=\(baselineFrontPID ?? 0)")
userWindowsAtStart = allUserWindowMap()
guard let settingsTop = freeOrigin(size: CGSize(width: 720, height: 620)),
      let peerTop = freeOrigin(size: CGSize(width: 800, height: 560),
                               avoid: [CGRect(origin: settingsTop, size: CGSize(width: 720, height: 620))]) else {
    print("REAL ABORT no_free_region ws_grid")
    restore()
    exit(6)
}
settingsOrigin = CGPoint(x: settingsTop.x, y: screenHeight - (settingsTop.y + 620))
peerOrigin = CGPoint(x: peerTop.x, y: screenHeight - (peerTop.y + 560))
print("REAL placement settings=\(settingsOrigin!) peer=\(peerOrigin!)")
// Everything that can move the cursor or own a test process starts below this line; a signal
// before it has nothing to restore, so the default immediate exit is safe.
installSignalHandlers()
for stale in NSRunningApplication.runningApplications(withBundleIdentifier: peerBundle) {
    terminate(stale, label: "stale peer")
}
try? FileManager.default.removeItem(atPath: peerOut)
let calibrationBase = raisedBase()
print("REAL raised_base=\(calibrationBase)")
let peerOpen = Process()
peerOpen.executableURL = URL(fileURLWithPath: "/usr/bin/open")
try? FileManager.default.removeItem(atPath: peerKeyOut)
var peerArgs = ["-n", peerApp, "--args", "--peer-out", peerOut, "--peer-key-out", peerKeyOut]
if let peerOrigin {
    peerArgs += ["--peer-origin", "\(peerOrigin.x),\(peerOrigin.y)"]
}
if ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_DYLIB"] != nil {
    peerArgs += ["--peer-level", "\(calibrationBase)"]
} else if ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_ABOVE_USER"] == "1" {
    peerArgs += ["--peer-level", "\(calibrationBase)"]
}
peerOpen.arguments = peerArgs
try? peerOpen.run()
peerOpen.waitUntilExit()
guard waitFor(6.0, { FileManager.default.fileExists(atPath: peerOut) }),
      let peerData = try? Data(contentsOf: URL(fileURLWithPath: peerOut)),
      let peerJSON = (try? JSONSerialization.jsonObject(with: peerData)) as? [String: Any],
      let pidNumber = peerJSON["pid"] as? NSNumber,
      let pid = pid_t(exactly: pidNumber.intValue), pid > 0,
      let peerRunning = NSRunningApplication(processIdentifier: pid),
      peerRunning.bundleIdentifier == peerBundle else {
    print("REAL ABORT peer_launch_failed app=\(peerApp) out=\(peerOut)")
    restore()
    exit(4)
}
peerPID = pid
peerRunning.activate(options: [.activateAllWindows])
guard waitFor(2.0, { NSWorkspace.shared.frontmostApplication?.processIdentifier == pid &&
                    windowRect(of: pid) != nil }) else {
    print("REAL ABORT peer_not_frontmost pid=\(pid)")
    restore()
    exit(4)
}
print("REAL peer pid=\(pid) window=\(String(describing: windowRect(of: pid)))")

for run in 0..<runs {
    let cold = run % 2 == 0
    var watch = Stopwatch()
    if cold {
        if !launchDev() {
            report.append("REAL run=\(run) mode=cold launch=FAIL")
            noteRoundTiming(run: run, cold: cold, result: "launch_failed", watch: watch)
            continue
        }
        if !waitFor(3.0, { read(targetsPath).contains("status ") }) {
            report.append("REAL run=\(run) mode=cold status=FAIL")
            noteRoundTiming(run: run, cold: cold, result: "status_failed", watch: watch)
            continue
        }
    } else if running(devBundle) == nil {
        report.append("REAL run=\(run) mode=warm app=FAIL")
        noteRoundTiming(run: run, cold: cold, result: "app_failed", watch: watch)
        continue
    }
    watch.lap("launch")
    let initialTargets = parseTargets(read(targetsPath))
    if let status = initialTargets.status { statusRect = status }

    // Abort if the cursor moved without us or the test build is no longer front.
    if let expected = expectedCursor, let now = CGEvent(source: nil)?.location {
        let dx = now.x - expected.x, dy = now.y - expected.y
        if (dx * dx + dy * dy).squareRoot() > 3 {
            report.append("REAL ABORT unexpected_cursor expected=\(expected.x),\(expected.y) now=\(now.x),\(now.y)")
            print(report.last!)
            noteRoundTiming(run: run, cold: cold, result: "unexpected_cursor", watch: watch)
            break
        }
    }
    guard let peerPID, let peerRunning = NSRunningApplication(processIdentifier: peerPID),
          let peerWindow = windowRect(of: peerPID) else {
        report.append("REAL ABORT peer_gone")
        print(report.last!)
        noteRoundTiming(run: run, cold: cold, result: "peer_gone", watch: watch)
        break
    }
    peerRunning.activate(options: [.activateAllWindows])
    // FAST-135 item 20: keep the old fixed 350 ms. A peer that loses the front after a quick
    // condition became true must have the same chance to show before the read below.
    sleepMs(350)
    if NSWorkspace.shared.frontmostApplication?.processIdentifier != peerPID {
        report.append("REAL ABORT peer_not_frontmost front_pid=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0) expected=\(peerPID)")
        print(report.last!)
        noteRoundTiming(run: run, cold: cold, result: "peer_not_frontmost", watch: watch)
        break
    }
    _ = peerWindow
    watch.lap("peer")
    // Warm runs: a background app's menu-opened non-activating panel is ordered out when the
    // system status menu closes. Bring the test build forward only for the open, then restore
    // the peer as front so the otherFront/key-window assertions still hold.
    if !cold, let dev = running(devBundle) {
        dev.activate(options: [.activateAllWindows])
        // FAST-135 item 20: keep the old fixed 300 ms before the status-menu click.
        sleepMs(300)
    }
    watch.lap("dev_front")

    let before = logOffset(logPath)
    var opened = menuSettings()
    if !opened {
        key(53)
        // The retry needs the old menu gone before it clicks the status item again. Keep the old
        // fixed 400 ms: a menu that reopens late must have the same chance to show.
        sleepMs(400)
        opened = menuSettings()
    }
    guard opened else {
        report.append("REAL ABORT settings_not_open run=\(run) menu=false")
        print(report.last!)
        noteRoundTiming(run: run, cold: cold, result: "settings_not_open", watch: watch)
        break
    }
    watch.lap("menu")
    // The panel keys itself one run-loop turn after ordering front. Wait for that line so the
    // key result is the settled state, not the pre-key snapshot.
    _ = waitFor(1.5) { readState(from: before).contains("key_window=1") }
    watch.lap("key_window")
    // A cold menu open briefly shows the pre-build shell and then re-shows the real panel.
    // Wait for the WindowServer to report the current target on-screen before parsing/clicking.
    let settingsReady = waitFor(3.5) {
        let fresh = parseTargets(read(targetsPath))
        guard let wid = fresh.windowNumber, wid > 0 else { return false }
        return windowOnscreen(wid)
    }
    print("REAL settings_ready=\(settingsReady)")
    watch.lap("ready")
    if !cold, peerPID > 0, let peerRunning = NSRunningApplication(processIdentifier: peerPID) {
        peerRunning.activate(options: [.activateAllWindows])
        // FAST-135 item 20: keep the old fixed 250 ms before the keeps read.
        sleepMs(250)
    }
    watch.lap("peer_front")
    let log = readState(from: before)
    let showLine = log.split(separator: "\n").first { $0.contains("show active=") }
    let showTime = showLine.flatMap { logTime(String($0)) }
    let requestLine = log.split(separator: "\n").first {
        $0.contains("code=settings.request") && $0.contains("stage=request")
    }
    let requestTime = requestLine.flatMap { logTime(String($0)) }
    let openMs = showTime.flatMap { show in requestTime.map { show > $0 ? show - $0 : 0 } } ?? 0
    openLatencies.append(openMs)
    // KEEPS: opening Settings must leave the keyboard with the peer. Read that state before this
    // harness reactivates anything here: an activation would hand the keyboard back and hide a
    // takeover. (A warm round restored the peer once above, because it had activated the test
    // build itself.) The short wait only covers the status menu closing. The harmless key is
    // posted only while the peer is frontmost and key; otherwise nothing is posted and the round
    // fails this check.
    let undisturbed = waitFor(0.5) {
        guard NSWorkspace.shared.frontmostApplication?.processIdentifier == peerPID,
              let state = peerKeyState() else { return false }
        return state.active && state.key
    }
    var keeps = false
    var keysBefore = -1
    var keysAfter = -1
    if undisturbed, let peerKeys = peerKeyState() {
        keysBefore = peerKeys.keys
        key(0) // harmless 'a'
        // Keep the whole 250 ms and read both sides afterwards, so a late takeover or a second
        // key is still seen.
        sleepMs(250)
        let after = peerKeyState()
        keysAfter = after?.keys ?? -1
        let stillPeer = (after?.active ?? false) && (after?.key ?? false)
        keeps = keysAfter == keysBefore + 1 && stillPeer
            && !readState(from: before).contains("key_window=1")
    } else {
        report.append("REAL run=\(run) keeps=FAIL peer_lost_keyboard front_pid=\(NSWorkspace.shared.frontmostApplication?.processIdentifier ?? 0) expected_peer=\(peerPID) state=\(String(describing: peerKeyState()))")
        print(report.last!)
        if let peerRunning = NSRunningApplication(processIdentifier: peerPID) {
            peerRunning.activate(options: [.activateAllWindows])
            sleepMs(150)
        }
    }
    if keeps { passKeeps += 1 }
    if openMs == 0 || !keeps {
        print("REAL timing request=\(requestLine ?? "nil") show=\(showLine ?? "nil") keys_before=\(keysBefore) keys_after=\(keysAfter) key_window=\(log.contains("key_window=1"))")
    }
    watch.lap("keeps")

    var targets = parseTargets(read(targetsPath))
    let bottomLeft = targets.window.map(isBottomLeft) ?? false
    if bottomLeft { passBottomLeft += 1 } else {
        report.append("REAL run=\(run) bottom_left=FAIL window=\(String(describing: targets.window))")
        print(report.last!)
    }
    let frontAtStart = NSWorkspace.shared.frontmostApplication?.processIdentifier
    if frontAtStart != peerPID {
        report.append("REAL ABORT user_returned front_pid=\(frontAtStart ?? 0) expected_peer=\(peerPID)")
        print(report.last!)
        noteRoundTiming(run: run, cold: cold, result: "user_returned", watch: watch)
        break
    }
    var frontOK = true
    watch.lap("bottom_left")

    // Sidebar rows first: this is the user's first interaction. Check every row.
    guard let devPID = running(devBundle)?.processIdentifier else {
        report.append("REAL ABORT dev_gone run=\(run)")
        print(report.last!)
        noteRoundTiming(run: run, cold: cold, result: "dev_gone", watch: watch)
        break
    }
    var rowResults: [Int: Bool] = [:]
    var firstClickKeyed = false
    var rowGuardOK = true
    for row in [1, 2, 0] {
        let rowLog = logOffset(logPath)
        var rowPoint: CGPoint?
        if let rect = targets.rows[row] {
            rowPoint = CGPoint(x: rect.midX, y: rect.midY)
        } else if let window = targets.window {
            rowPoint = CGPoint(x: window.minX + 100, y: window.minY + window.height - 110)
        }
        let clickStart = nowMs()
        if let point = rowPoint {
            let owner = wsAnswer(quartz(point))
            if owner.pid != devPID {
                let wid = targets.windowNumber ?? 0
                print("REAL row_guard row=\(row) owner=\(owner.pid) expected=\(devPID) point=\(point) settings_wid=\(wid) settings_state=\(describeWindow(wid))")
                let info = (CGWindowListCopyWindowInfo([.optionAll, .excludeDesktopElements],
                                                       kCGNullWindowID) as? [[String: Any]]) ?? []
                for window in info where (window[kCGWindowOwnerPID as String] as? pid_t) == devPID {
                    print("REAL row_guard_dev_wid wid=\(window[kCGWindowNumber as String] ?? "?") layer=\(window[kCGWindowLayer as String] ?? "?") onscreen=\(window[kCGWindowIsOnscreen as String] ?? "?") bounds=\(window[kCGWindowBounds as String] ?? "?")")
                }
                rowGuardOK = false
                rowResults[row] = false
                break
            }
            print("REAL row_owner row=\(row) pid=\(owner.pid) expected=\(devPID)")
            click(point)
        }
        // The select line is written before the pane attaches; the attach rewrites the targets
        // file. Keep the old 300 + 200 ms fixed window (FAST-135 item 20), so a late second
        // attach can still show before the reach read.
        sleepMs(500)
        let lines = readState(from: rowLog)
        let committed = rowCommitted(lines, row: row)
        if committed, let t = logTime(lines), t > clickStart { clickLatencies.append(t - clickStart) }
        rowResults[row] = committed
        if committed && row == 1 {
            // TAKES: after the first real click the page change is already committed; wait for
            // the post-frame handover to key the panel.
            firstClickKeyed = waitFor(1.5) {
                readState(from: rowLog).contains("key_window=1")
            }
        }
        if committed {
            let paneTargets = parseTargets(read(targetsPath))
            for (id, ok) in paneTargets.reach where id.hasPrefix("p\(row)-") {
                reachSeen[id] = (reachSeen[id] ?? true) && ok
            }
        }
        print("REAL row row=\(row) committed=\(committed) lines=\(lines.split(separator: "\n").filter { $0.contains("code=settings.sidebar_select") }.joined(separator: "|"))")
    }
    watch.lap("rows")
    if !rowGuardOK {
        // A row point is not owned by the test build (old REG-154 build or a closed panel).
        // Never post the click; emit a safe partial run so the expected-red build still has a
        // summary line, and let the caller's pass counts fail the run.
        let frameLine = targets.window.map { "\($0.origin.x),\($0.origin.y),\($0.size.width),\($0.size.height)" } ?? "?"
        let partial = "REAL run=\(run) mode=\(cold ? "cold" : "warm") open=\(opened) keeps=false takes=false click=false row2=false row0=false switch=false popup=false speed=false preview=false rekey=false tab=false esc=false gear=false menu=false level=false reach=false reach_n=0/0/0 front=false bottom_left=\(bottomLeft) open_ms=\(openMs) click_ms=0 rows=\(targets.rows.count) frame=\(frameLine)"
        report.append(partial)
        print(partial)
        noteRoundTiming(run: run, cold: cold, result: "row_guard", watch: watch)
        continue
    }
    let clicked = rowResults[1] == true
    print("REAL targets rows=\(targets.rows.count) ctl=\(targets.controls.keys.sorted())")
    let row2 = rowResults[2] == true
    let row0 = rowResults[0] == true
    if clicked { passClick += 1 }
    if row2 { passRow2 += 1 }
    if row0 { passRow0 += 1 }
    frontOK = frontOK && NSWorkspace.shared.frontmostApplication?.processIdentifier == peerPID

    // Re-read after row 0 attached General: the control rects are written per attach.
    let rawTargets = read(targetsPath)
    targets = parseTargets(rawTargets)
    print("REAL targets_after_rows ctl=\(targets.controls.keys.sorted())")
    print("REAL targets_raw=\n\(rawTargets)")
    if runs == 1, let window = targets.window {
        let top = screenHeight - (window.origin.y + window.height)
        let capture = Process()
        capture.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
        capture.arguments = ["-x", "-R\(window.origin.x),\(top),\(window.width),\(window.height)", scratch + "/settings-debug.png"]
        try? capture.run()
        capture.waitUntilExit()
        print("REAL capture=\(scratch)/settings-debug.png")
    }

    // Controls, back on General (row 0).
    let hashLine = lastHash(in: log)
    var hashBefore = hashLine
    let switchLog = logOffset(logPath)
    _ = clickControl("auto-switch", targets: targets)
    // Kept as a fixed 300 ms: the fingerprint is the only record of the toggle, so a toggle
    // that reverts after the first line must have time to show before this read (FAST-135).
    sleepMs(300)
    let switchLines = readState(from: switchLog)
    let hashAfterSwitch = lastHash(in: switchLines)
    let switchOK = !hashAfterSwitch.isEmpty && hashAfterSwitch != hashBefore
    if switchOK { passSwitch += 1 }
    hashBefore = hashAfterSwitch
    watch.lap("switch")

    let popupLog = logOffset(logPath)
    // A single connected display (or a config starting on either item) can make one direction
    // close the popup on the current item instead of moving the selection. Try the direction
    // that worked last round first, then the other one once; a popup that ignores keys or
    // closes early still fails because the selection fingerprint must change (#186).
    let primaryKey: CGKeyCode = popupDirectionDown ? 125 : 126
    let fallbackKey: CGKeyCode = popupDirectionDown ? 126 : 125
    _ = clickControl("display", targets: targets)
    // The Down/Return need the popup menu open. Keep the old fixed 300 ms: a menu that closes
    // early must still be closed when the keys arrive, not merely when the first condition was
    // observed (FAST-135 item 20).
    sleepMs(300)
    key(primaryKey)
    key(36)
    // Wait for the selection's fingerprint; a selection that never lands still fails.
    _ = waitFor(0.3) {
        let h = lastHash(in: readState(from: popupLog))
        return !h.isEmpty && h != hashBefore
    }
    var popupLines = readState(from: popupLog)
    var hashAfterPopup = lastHash(in: popupLines)
    var popupOK = !hashAfterPopup.isEmpty && hashAfterPopup != hashBefore
    var usedDown = primaryKey == 125
    if !popupOK {
        _ = clickControl("display", targets: targets)
        sleepMs(300)
        key(fallbackKey)
        key(36)
        _ = waitFor(0.3) {
            let h = lastHash(in: readState(from: popupLog))
            return !h.isEmpty && h != hashBefore
        }
        popupLines = readState(from: popupLog)
        hashAfterPopup = lastHash(in: popupLines)
        popupOK = !hashAfterPopup.isEmpty && hashAfterPopup != hashBefore
        usedDown = fallbackKey == 125
    }
    if popupOK {
        passPopup += 1
        popupDirectionDown = !usedDown
    }
    hashBefore = hashAfterPopup
    watch.lap("popup")

    // The motion controls sat at the bottom of the General page and were clipped at the old
    // 500 pt default; a smaller window can still clip them. Scroll them into view and re-read
    // the live rects before clicking.
    var speedTargets = parseTargets(read(targetsPath))
    for _ in 0..<3 {
        guard let rect = speedTargets.controls["motion-speed"], rect.minY < 140 else { break }
        scrollSettingsPage(targets: speedTargets)
        speedTargets = parseTargets(read(targetsPath))
    }
    let speedLog = logOffset(logPath)
    var speedOK = false
    var speedTried: [String] = []
    if let rect = speedTargets.controls["motion-speed"] {
        // The speed control is absolute (set tier). Because config persists across runs, the
        // max segment may already be selected and a click is correctly a no-op. Probe distinct
        // segments and condition-wait for the fingerprint instead of assuming one click works.
        print("REAL speed_rect=\(rect)")
        let xs = [rect.minX + rect.width / 6.0, rect.maxX - 12.0, rect.midX]
        for x in xs {
            click(CGPoint(x: x, y: rect.midY))
            let changed = waitFor(1.2) {
                let h = lastHash(in: readState(from: speedLog))
                return !h.isEmpty && h != hashBefore
            }
            speedTried.append(String(format: "%.0f:%@", x, changed ? "changed" : "same"))
            if changed { speedOK = true; break }
        }
    }
    if speedOK { passSpeed += 1 }
    print("REAL speed_probe before=\(hashBefore) tries=\(speedTried.joined(separator: ","))")
    watch.lap("speed")

    // Preview: scroll the page with real wheel events, re-read targets, click the button.
    let previewLog = logOffset(logPath)
    scrollSettingsPage(targets: targets)
    targets = parseTargets(read(targetsPath))
    for (id, ok) in targets.reach where id.hasPrefix("p0-") {
        reachSeen[id] = (reachSeen[id] ?? true) && ok
    }
    let previewHit = clickControl("motion-preview", targets: targets)
    // The check needs the product's action line, not 450 ms. A preview that never starts still
    // fails; a late collapse is caught by the rekey wait below.
    _ = waitFor(0.45) {
        let text = readState(from: previewLog)
        return text.contains("code=settings.preview action=clicked")
            || text.contains("code=settings.preview action=start")
    }
    let previewLines = readState(from: previewLog)
    let previewOK = previewHit && (previewLines.contains("code=settings.preview action=clicked")
        || previewLines.contains("code=settings.preview action=start"))
    if previewOK { passPreview += 1 }
    watch.lap("preview")

    // Preview's notch window takes key while it expands; wait for the panel's scheduled rekey
    // (after the notch collapses) before measuring the level transition. The rekey timer is
    // duration + exit + 0.25 s and duration can be 2.4 s, so 2.5 s was too short.
    let settingsWID = targets.windowNumber ?? 0
    let rekeyOK = waitFor(4.0) {
        let segment = readState(from: previewLog)
        let keyed = readLevelForSegment(segment, window: settingsWID,
                                        raised: ProcessInfo.processInfo.environment["GLANCE_REAL_INPUT_ABOVE_USER"] == "1")
        return segment.contains("code=settings.preview action=rekey") && keyed == 3
    }
    let rekeySegment = readState(from: previewLog)
    print("REAL rekey_probe ok=\(rekeyOK) rekey_line=\(rekeySegment.contains("code=settings.preview action=rekey")) intended=\(String(describing: lastIntendedLevel(window: settingsWID)))")
    if rekeyOK { passRekey += 1 }
    watch.lap("rekey")
    // Tab with one retry if the first key lands during the notch/rekey hand-off.
    let tabLog = logOffset(logPath)
    key(48) // Tab
    // Kept as a fixed 300 ms: the focus line is read as the last one for this key, so a later
    // handover line must have time to replace an early good one (FAST-135).
    sleepMs(300)
    var tabText = readState(from: tabLog)
    if !tabText.contains("code=settings.input kind=focus_after keycode=48") {
        key(48)
        sleepMs(300)
        tabText = readState(from: tabLog)
    }
    let tabLine = tabText.split(separator: "\n").last {
        $0.contains("code=settings.input kind=focus_after keycode=48")
    }
    let tabFirst = tabLine?.split(separator: " ").first { $0.hasPrefix("first=") }.map(String.init)
    let tabOK = tabFirst != nil
        && tabFirst != "first=NSTableView"
        && tabFirst != "first=GlanceSettingsSidebarTable"
        && tabFirst != "first=nil"
    if tabOK { passTab += 1 }
    if !tabOK { print("REAL tab lines=\(tabText.split(separator: "\n").filter { $0.contains("code=48") }.joined(separator: "|"))") }
    watch.lap("tab")

    let levelOK = levelTransition(targets: targets)
    if levelOK { passLevel += 1 }
    frontOK = frontOK && NSWorkspace.shared.frontmostApplication?.processIdentifier == peerPID
    watch.lap("level")

    let escLog = logOffset(logPath)
    let escStart = nowMs()
    key(53) // Esc
    let escOK = waitFor(2.0) { readState(from: escLog).contains("closed") }
    let escMs = nowMs() - escStart
    if escOK { passEsc += 1 }
    print("REAL esc_probe ok=\(escOK) ms=\(escMs)")
    watch.lap("esc")

    // Reopen every run with the real notch hover + gear, after Settings has closed.
    var gearOK = false
    let menuOK = opened
    if menuOK { passMenu += 1 }
    try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
    // The old 1200 ms waited for Settings to leave the screen and the expanded notch to
    // collapse. Both are readable; the cap stays 1200 so a late collapse keeps its window.
    let closingWID = targets.windowNumber
    _ = waitFor(1.2) {
        let settingsGone = closingWID.map { !windowOnscreen($0) } ?? true
        return settingsGone && notchPanel() == nil
    }
    gearOK = notchGearClick()
    if gearOK { passGear += 1 }
    if gearOK {
        // Leave no window for the next run; every run opens through the status menu again.
        key(53)
        _ = waitFor(0.5) {
            let fresh = parseTargets(read(targetsPath))
            guard let wid = fresh.windowNumber else { return true }
            return !windowOnscreen(wid)
        }
    }
    watch.lap("gear")

    if frontOK { passFront += 1 }
    let frameLine = targets.window.map { "\($0.origin.x),\($0.origin.y),\($0.size.width),\($0.size.height)" } ?? "?"
    framesSeen.insert(frameLine)
    lastFrame = lastHash(in: readState(from: speedLog))
    let reachCounts = (0...2).map { pane in reachSeen.keys.filter { $0.hasPrefix("p\(pane)-") }.count }
    let reachOK = (0...2).allSatisfy { pane in
        let entries = reachSeen.filter { $0.key.hasPrefix("p\(pane)-") }
        return entries.count >= 2 && entries.values.allSatisfy { $0 }
    }
    let reachN = reachCounts.map(String.init).joined(separator: "/")
    if reachOK { passReach += 1 }
    if !reachOK {
        let bad = reachSeen.filter { !$0.value }.keys.sorted().joined(separator: ",")
        print("REAL reach_bad ids=\(bad) counts=\(reachN)")
    }
    let takes = clicked && firstClickKeyed && tabOK && escOK
    if takes { passTakes += 1 }
    watch.lap("final")
    let line = "REAL run=\(run) mode=\(cold ? "cold" : "warm") open=\(opened) keeps=\(keeps) takes=\(takes) click=\(clicked) row2=\(row2) row0=\(row0) switch=\(switchOK) popup=\(popupOK) speed=\(speedOK) preview=\(previewOK) rekey=\(rekeyOK) tab=\(tabOK) esc=\(escOK) gear=\(gearOK) menu=\(menuOK) level=\(levelOK) reach=\(reachOK) reach_n=\(reachN) front=\(frontOK) bottom_left=\(bottomLeft) open_ms=\(openMs) click_ms=\(clickLatencies.last ?? 0) rows=\(targets.rows.count) frame=\(frameLine)"
    report.append(line)
    print(line)
    noteRoundTiming(run: run, cold: cold, result: "done", watch: watch)

}

func percentile(_ values: [UInt64], _ p: Double) -> UInt64 {
    guard !values.isEmpty else { return 0 }
    let sorted = values.sorted()
    return sorted[Int((Double(sorted.count - 1) * p).rounded())]
}

// The summary must equal the per-run tally; this is the self-check that caught the menu counter.
func runTally(_ field: String) -> Int {
    report.filter { $0.contains(" \(field)=true") }.count
}
var selfCheckOK = true
for (field, count) in [
    ("keeps", passKeeps), ("takes", passTakes), ("click", passClick), ("row2", passRow2), ("row0", passRow0),
    ("switch", passSwitch), ("popup", passPopup), ("speed", passSpeed),
    ("preview", passPreview), ("rekey", passRekey), ("tab", passTab), ("esc", passEsc),
    ("gear", passGear), ("menu", passMenu), ("level", passLevel), ("reach", passReach),
    ("front", passFront), ("bottom_left", passBottomLeft),
] {
    let tally = runTally(field)
    if tally != count {
        print("REAL_SELFCHECK_FAIL field=\(field) summary=\(count) tally=\(tally)")
        selfCheckOK = false
    }
}
print("REAL_SELFCHECK \(selfCheckOK ? "PASS" : "FAIL")")
report.append("REAL_SELFCHECK \(selfCheckOK ? "PASS" : "FAIL")")
report.append("REAL_SUMMARY runs=\(runs) keeps=\(passKeeps) takes=\(passTakes) click=\(passClick) row2=\(passRow2) row0=\(passRow0) switch=\(passSwitch) popup=\(passPopup) speed=\(passSpeed) preview=\(passPreview) rekey=\(passRekey) tab=\(passTab) esc=\(passEsc) gear=\(passGear) menu=\(passMenu) level=\(passLevel) reach=\(passReach) front=\(passFront) bottom_left=\(passBottomLeft) open_p50=\(percentile(openLatencies, 0.5)) open_p95=\(percentile(openLatencies, 0.95)) click_p50=\(percentile(clickLatencies, 0.5)) click_p95=\(percentile(clickLatencies, 0.95)) frames=\(framesSeen.count)")
// Exactly F, atomically: a reader never sees a half-written report, and a failed write is a
// failed run (the away bundle's evidence would otherwise be missing or stale).
var reportWritten = false
do {
    try report.joined(separator: "\n").write(toFile: reportPath, atomically: true,
                                            encoding: .utf8)
    reportWritten = true
} catch {
    print("REAL report_write=FAIL path=\(reportPath) error=\(error.localizedDescription)")
}
print(report.last!)
if !selfCheckOK || !reportWritten {
    restore()
    exit(1)
}
