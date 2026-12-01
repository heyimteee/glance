// Real-input certification for the #84 Settings panel (opt-in; moves the real cursor).
//
// Preconditions (enforced by the caller): the user is away and has allowed real input for this
// run. This script never touches Discord, never reads the pasteboard, never requests Calendar.
//
// It quits Helium (allowed), quits the user's Glance by exact PID, launches the .dev build,
// opens a scratch TextEdit document, posts real HID events, and restores everything at the end.

import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

let screenHeight = NSScreen.screens.first?.frame.height ?? 1169

func quartz(_ point: CGPoint) -> CGPoint {
    CGPoint(x: point.x, y: screenHeight - point.y)
}

func sleepMs(_ ms: Int) {
    usleep(useconds_t(ms * 1000))
}

func postMouse(_ type: CGEventType, at point: CGPoint) {
    let source = CGEventSource(stateID: .hidSystemState)
    guard let event = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: quartz(point), mouseButton: .left) else { return }
    event.setIntegerValueField(.mouseEventClickState, value: 1)
    event.post(tap: .cghidEventTap)
}

func click(_ point: CGPoint) {
    postMouse(.mouseMoved, at: point)
    sleepMs(40)
    postMouse(.leftMouseDown, at: point)
    sleepMs(70)
    postMouse(.leftMouseUp, at: point)
    sleepMs(160)
}

func key(_ code: CGKeyCode, flags: CGEventFlags = []) {
    let source = CGEventSource(stateID: .hidSystemState)
    if let down = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: true) {
        down.flags = flags
        down.post(tap: .cghidEventTap)
    }
    sleepMs(35)
    if let up = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: false) {
        up.flags = flags
        up.post(tap: .cghidEventTap)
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
    var window: CGRect?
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
        case "window": targets.window = rect
        case "row":
            if let indexPart = parts.first(where: { $0.hasPrefix("index=") }),
               let index = Int(indexPart.dropFirst("index=".count)) {
                targets.rows[index] = rect
            }
        case "ctl":
            if let idPart = parts.first(where: { $0.hasPrefix("id=") }) {
                targets.controls[String(idPart.dropFirst(3))] = rect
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

// ---------------------------------------------------------------------------------------------

let home = NSHomeDirectory()
let logPath = "\(home)/Library/Logs/GlanceDev.log"
let targetsPath = "\(home)/Library/Logs/GlanceDev-targets.log"
let devApp = "\(home)/Applications/Glance Dev.app"
let devBundle = "com.heyimteee.glance.dev"
let scratch = "/tmp/opencode/glance-real-input-scratch.txt"
let reportPath = "/tmp/opencode/glance-real-input-report.txt"
let runs = Int(CommandLine.arguments.dropFirst().first ?? "20") ?? 20

guard CGPreflightPostEventAccess() else {
    print("PREFLIGHT_FAILED post_event_access=false binary=\(CommandLine.arguments[0])")
    print("Grant Accessibility/PostEvent permission to the exact binary above, then re-run.")
    exit(2)
}
let cursor = CGEvent(source: nil)?.location ?? .zero
print("REAL preflight post_event_access=true cursor=\(cursor.x),\(cursor.y)")

let texteditWasRunning = running("com.apple.TextEdit") != nil
let userGlanceWasRunning = running("com.heyimteee.glance") != nil
let heliumWasRunning = running("net.imput.helium") != nil

func restore() {
    // Only our scratch document, saving nothing.
    let closeScript = """
    tell application "TextEdit"
        try
            close (every document whose name is "glance-real-input-scratch.txt") saving no
        end try
    end tell
    """
    if let script = NSAppleScript(source: closeScript) {
        var error: NSDictionary?
        script.executeAndReturnError(&error)
    }
    if !texteditWasRunning, let textedit = running("com.apple.TextEdit") {
        terminate(textedit, label: "TextEdit")
    }
    if let dev = running(devBundle) {
        terminate(dev, label: "Glance Dev")
    }
    // The user's Glance was not running at the start of this run; leave it not running.
    if heliumWasRunning,
       let helium = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "net.imput.helium") {
        let config = NSWorkspace.OpenConfiguration()
        config.activates = false
        NSWorkspace.shared.openApplication(at: helium, configuration: config) { _, _ in }
    }
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: cursor, mouseButton: .left)?.post(tap: .cghidEventTap)
    sleepMs(400)
    // Verify our own processes are really gone; terminate() can wedge an app.
    if let textedit = running("com.apple.TextEdit") {
        kill(textedit.processIdentifier, SIGTERM)
        _ = waitFor(2.0) { running("com.apple.TextEdit") == nil }
    }
    if let dev = running(devBundle) {
        kill(dev.processIdentifier, SIGTERM)
        _ = waitFor(2.0) { running(devBundle) == nil }
    }
    let glance = running("com.heyimteee.glance")
    let discord = running("com.hnc.Discord")
    let helium = running("net.imput.helium")
    print("REAL restored cursor=\(cursor.x),\(cursor.y) user_glance=\(glance != nil) textedit=\(running("com.apple.TextEdit") != nil) dev=\(running(devBundle) != nil) discord=\(discord != nil) helium=\(helium != nil)")
}

defer { restore() }

// Quit Helium gracefully (allowed for this run).
if running("net.imput.helium") != nil {
    if let script = NSAppleScript(source: "tell application \"Helium\" to quit") {
        var error: NSDictionary?
        script.executeAndReturnError(&error)
    }
    _ = waitFor(3.0) { running("net.imput.helium") == nil }
    print("REAL quit Helium")
}

// Quit the user's Glance by exact PID.
if userGlanceWasRunning, let glance = running("com.heyimteee.glance") {
    let pid = glance.processIdentifier
    terminate(glance, label: "user Glance")
    _ = waitFor(2.0) { running("com.heyimteee.glance") == nil }
    print("REAL quit user Glance pid=\(pid)")
}

func launchDev() -> Bool {
    if let dev = running(devBundle) {
        terminate(dev, label: "Glance Dev (stale)")
    }
    try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
    let open = Process()
    open.executableURL = URL(fileURLWithPath: "/usr/bin/open")
    open.arguments = ["-n", devApp, "--args", "--glance-harness=real-input"]
    try? open.run()
    open.waitUntilExit()
    let launched = waitFor(6.0) { running(devBundle) != nil }
    let status = waitFor(8.0) { read(targetsPath).contains("status ") }
    return launched && status
}

func menuSettings() -> Bool {
    guard let raw = statusRect ?? parseTargets(read(targetsPath)).status else { return false }
    let point = CGPoint(x: raw.midX, y: raw.midY)
    click(point)
    sleepMs(350)
    for _ in 0..<3 {
        key(125) // Down
    }
    lastMenuReturnMs = nowMs()
    key(36) // Return
    return waitFor(6.0) { read(targetsPath).contains("window ") }
}

func clickControl(_ id: String, targets: Targets) -> Bool {
    guard let rect = targets.controls[id] else { return false }
    click(CGPoint(x: rect.midX, y: rect.midY))
    return true
}

func lastLevel(in text: String) -> Int? {
    let lines = text.split(separator: "\n").filter { $0.contains("level=") }
    guard let line = lines.last, let range = line.range(of: "level=") else { return nil }
    return Int(line[range.upperBound...].prefix(while: { $0.isNumber }))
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
    guard let window = targets.window, let textedit = running("com.apple.TextEdit") else { return false }
    let before = lastLevel(in: read(logPath))
    guard before == 3 else { return false }
    // Click the TextEdit window: Settings must resign key and drop to normal level.
    if let te = windowRect(of: textedit.processIdentifier) {
        click(CGPoint(x: te.midX, y: te.midY))
    } else {
        click(CGPoint(x: window.midX + 260, y: window.midY))
    }
    sleepMs(350)
    let normal = lastLevel(in: read(logPath)) == 0
    // Click the Settings title bar: it must come forward, become key and float again.
    click(CGPoint(x: window.midX, y: window.maxY - 14))
    sleepMs(350)
    let restored = lastLevel(in: read(logPath)) == 3 && read(logPath).contains("key_window=1")
    return normal && restored
}

func notchGearClick() -> Bool {
    // Hover the notch to expand, then click the gear in the header.
    let notch = CGPoint(x: screenHeight == 1169 ? 900 : (NSScreen.screens.first?.frame.midX ?? 900), y: screenHeight - 8)
    postMouse(.mouseMoved, at: notch)
    sleepMs(700)
    guard let dev = running(devBundle) else { return false }
    // Dump every window of the app so the notch panel can be identified.
    let dumpOptions: CGWindowListOption = [.optionAll, .excludeDesktopElements]
    let dump = CGWindowListCopyWindowInfo(dumpOptions, kCGNullWindowID) as? [[String: Any]] ?? []
    for window in dump {
        guard let owner = window[kCGWindowOwnerPID as String] as? pid_t, owner == dev.processIdentifier,
              let bounds = window[kCGWindowBounds as String] as? [String: Any] else { continue }
        print("REAL win bounds=\(bounds) layer=\(window[kCGWindowLayer as String] ?? "?") alpha=\(window[kCGWindowAlpha as String] ?? "?") onscreen=\(window[kCGWindowIsOnscreen as String] ?? "?")")
    }
    if let frame = windowRect(of: dev.processIdentifier, minHeight: 30) {
        print("REAL gear_frame=\(frame)")
    } else {
        // Try clicking the notch to expand, then look again.
        click(notch)
        sleepMs(700)
    }
    guard let frame = windowRect(of: dev.processIdentifier, minHeight: 30) else {
        print("REAL gear_frame=none")
        return false
    }
    var attempts: [CGPoint] = []
    for dx in [44.0, 56.0, 68.0, 80.0, 92.0] {
        for dy in [10.0, 18.0, 26.0, 34.0] {
            attempts.append(CGPoint(x: frame.maxX - dx, y: frame.maxY - dy))
        }
    }
    for point in attempts {
        try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
        click(point)
        if waitFor(0.9, { read(targetsPath).contains("window ") }) {
            return true
        }
    }
    return false
}

func readState(from offset: UInt64) -> String {
    newLogLines(logPath, from: offset)
}

var lastMenuReturnMs: UInt64 = 0
var statusRect: CGRect?
var report: [String] = []
var passKey = 0, passClick = 0, passRow2 = 0, passRow0 = 0, passSwitch = 0, passPopup = 0, passSpeed = 0, passEsc = 0, passGear = 0, passFront = 0, passLevel = 0
var openLatencies: [UInt64] = [], clickLatencies: [UInt64] = []
var framesSeen: Set<String> = []
var lastFrame: String = ""

for run in 0..<runs {
    let cold = run % 2 == 0
    if cold {
        if !launchDev() {
            report.append("REAL run=\(run) mode=cold launch=FAIL")
            continue
        }
        if !waitFor(3.0, { read(targetsPath).contains("status ") }) {
            report.append("REAL run=\(run) mode=cold status=FAIL")
            continue
        }
    }
    let initialTargets = parseTargets(read(targetsPath))
    if let status = initialTargets.status { statusRect = status }

    // Scratch TextEdit document frontmost for every run.
    FileManager.default.createFile(atPath: scratch, contents: Data("Glance real-input scratch. Do not save.\n".utf8))
    let openText = Process()
    openText.executableURL = URL(fileURLWithPath: "/usr/bin/open")
    openText.arguments = ["-a", "TextEdit", scratch]
    try? openText.run()
    openText.waitUntilExit()
    sleepMs(600)
    running("com.apple.TextEdit")?.activate(options: [])
    sleepMs(400)

    let before = logOffset(logPath)
    let opened = menuSettings()
    let log = readState(from: before)
    let showLine = log.split(separator: "\n").first { $0.contains("show active=") }
    let showTime = showLine.flatMap { logTime(String($0)) }
    let requestLine = log.split(separator: "\n").first { $0.hasSuffix(" request") }
    let requestTime = requestLine.flatMap { logTime(String($0)) }
    let openMs = showTime.flatMap { show in requestTime.map { show > $0 ? show - $0 : 0 } } ?? 0
    openLatencies.append(openMs)
    let keyOK = log.contains("key_window=1") && log.contains("show active=")
    if keyOK { passKey += 1 }

    var targets = parseTargets(read(targetsPath))
    let frontAtStart = frontmostBundle()
    if frontAtStart != "com.apple.TextEdit" {
        report.append("REAL ABORT user_returned front=\(frontAtStart ?? "nil")")
        print(report.last!)
        break
    }
    var frontOK = true

    // Sidebar rows first: this is the user's first interaction. Check every row.
    var rowResults: [Int: Bool] = [:]
    for row in [1, 2, 0] {
        let rowLog = logOffset(logPath)
        var rowPoint: CGPoint?
        if let rect = targets.rows[row] {
            rowPoint = CGPoint(x: rect.midX, y: rect.midY)
        } else if let window = targets.window {
            rowPoint = CGPoint(x: window.minX + 100, y: window.minY + window.height - 110)
        }
        let clickStart = nowMs()
        if let point = rowPoint { click(point) }
        sleepMs(300)
        let lines = readState(from: rowLog)
        let committed = lines.contains("sidebar row=\(row)")
        if committed, let t = logTime(lines), t > clickStart { clickLatencies.append(t - clickStart) }
        rowResults[row] = committed
        print("REAL row row=\(row) committed=\(committed) lines=\(lines.split(separator: "\n").filter { $0.contains("sidebar row=") }.joined(separator: "|"))")
        sleepMs(200)
    }
    let clicked = rowResults[1] == true
    print("REAL targets rows=\(targets.rows.count) ctl=\(targets.controls.keys.sorted())")
    let row2 = rowResults[2] == true
    let row0 = rowResults[0] == true
    if clicked { passClick += 1 }
    if row2 { passRow2 += 1 }
    if row0 { passRow0 += 1 }
    frontOK = frontOK && frontmostBundle() == "com.apple.TextEdit"

    // Re-read after row 0 attached General: the control rects are written per attach.
    targets = parseTargets(read(targetsPath))
    print("REAL targets_after_rows ctl=\(targets.controls.keys.sorted())")

    // Controls, back on General (row 0).
    let hashLine = log.split(separator: "\n").last { $0.contains("hash=") }.map(String.init) ?? ""
    var hashBefore = hashLine
    let switchLog = logOffset(logPath)
    _ = clickControl("auto-switch", targets: targets)
    sleepMs(300)
    let switchLines = readState(from: switchLog)
    let hashAfterSwitch = switchLines.split(separator: "\n").last { $0.contains("hash=") }.map(String.init) ?? ""
    let switchOK = !hashAfterSwitch.isEmpty && hashAfterSwitch != hashBefore
    if switchOK { passSwitch += 1 }
    hashBefore = hashAfterSwitch

    let popupLog = logOffset(logPath)
    _ = clickControl("display", targets: targets)
    sleepMs(300)
    key(125)
    key(36)
    sleepMs(300)
    let popupLines = readState(from: popupLog)
    let hashAfterPopup = popupLines.split(separator: "\n").last { $0.contains("hash=") }.map(String.init) ?? ""
    let popupOK = !hashAfterPopup.isEmpty && hashAfterPopup != hashBefore
    if popupOK { passPopup += 1 }
    hashBefore = hashAfterPopup

    let speedLog = logOffset(logPath)
    if let rect = targets.controls["motion-speed"] {
        click(CGPoint(x: rect.maxX - 12, y: rect.midY))
    }
    sleepMs(300)
    let speedLines = readState(from: speedLog)
    let hashAfterSpeed = speedLines.split(separator: "\n").last { $0.contains("hash=") }.map(String.init) ?? ""
    let speedOK = !hashAfterSpeed.isEmpty && hashAfterSpeed != hashBefore
    if speedOK { passSpeed += 1 }

    let levelOK = levelTransition(targets: targets)
    if levelOK { passLevel += 1 }
    frontOK = frontOK && frontmostBundle() == "com.apple.TextEdit"

    key(48) // Tab
    sleepMs(120)
    let escLog = logOffset(logPath)
    key(53) // Esc
    sleepMs(450)
    let escOK = readState(from: escLog).contains("closed")
    if escOK { passEsc += 1 }

    // Reopen: even runs via the notch gear, odd runs warm via the menu.
    var gearOK = false
    try? "".write(toFile: targetsPath, atomically: true, encoding: .utf8)
    if run % 2 == 0 {
        gearOK = notchGearClick()
        if gearOK { passGear += 1 }
    } else {
        gearOK = menuSettings()
    }

    if frontOK { passFront += 1 }
    let frameLine = targets.window.map { "\($0.origin.x),\($0.origin.y),\($0.size.width),\($0.size.height)" } ?? "?"
    framesSeen.insert(frameLine)
    lastFrame = hashAfterSpeed
    let line = "REAL run=\(run) mode=\(cold ? "cold" : "warm") open=\(opened) key=\(keyOK) click=\(clicked) row2=\(row2) row0=\(row0) switch=\(switchOK) popup=\(popupOK) speed=\(speedOK) esc=\(escOK) gear=\(gearOK) level=\(levelOK) front=\(frontOK) open_ms=\(openMs) click_ms=\(clickLatencies.last ?? 0) rows=\(targets.rows.count) frame=\(frameLine)"
    report.append(line)
    print(line)

    if run % 2 == 1 {
        // Close the warm window before the next cold relaunch.
        key(53)
        sleepMs(300)
    }
}

func percentile(_ values: [UInt64], _ p: Double) -> UInt64 {
    guard !values.isEmpty else { return 0 }
    let sorted = values.sorted()
    return sorted[Int((Double(sorted.count - 1) * p).rounded())]
}

report.append("REAL_SUMMARY runs=\(runs) key=\(passKey) click=\(passClick) row2=\(passRow2) row0=\(passRow0) switch=\(passSwitch) popup=\(passPopup) speed=\(passSpeed) esc=\(passEsc) gear=\(passGear) level=\(passLevel) front=\(passFront) open_p50=\(percentile(openLatencies, 0.5)) open_p95=\(percentile(openLatencies, 0.95)) click_p50=\(percentile(clickLatencies, 0.5)) click_p95=\(percentile(clickLatencies, 0.95)) frames=\(framesSeen.count)")
try? report.joined(separator: "\n").write(toFile: reportPath, atomically: true, encoding: .utf8)
print(report.last!)
