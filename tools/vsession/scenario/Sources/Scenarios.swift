import Foundation
import AppKit
import CoreGraphics

struct VSCheck {
    let id: String
    let ok: Bool
    let detail: [String: Any]

    var object: [String: Any] {
        var value: [String: Any] = ["id": id, "ok": ok]
        value["detail"] = detail
        return value
    }
}

enum ScenarioPath: String {
    case notchHover = "notch-hover"
    case statusItemPress = "status-item-press"
    case routedMenuItemClick = "routed-menu-item-click"
    case routedSettingsClick = "routed-settings-click"
    case keyboard = "keyboard"
    case notchGearClick = "notch-gear-click"
    case activationRequest = "activation-request"
    case settingsScroll = "settings-scroll"
    case shelfPasteHotkey = "shelf-paste-hotkey"
    /// Stage host only: the status item's own button pressed in-process (opens the real menu).
    case statusItemInProcessPress = "status-item-in-process-press"
    /// Stage host only: type-select of the menu item, then Return, with the driver's tagged keys.
    case menuKeyboardSelect = "menu-keyboard-select"
}

let scenarioSetupDirect: [String: [String]] = [:]

let scenarioPaths: [String: Set<ScenarioPath>] = [
    "hidden-flow": [.notchHover, .notchGearClick, .routedSettingsClick, .keyboard],
    "reg027": [.notchHover, .notchGearClick],
    "gear-click-right-after-wake": [.notchHover, .notchGearClick],
    "gear-click-right-after-wake-negative": [.notchHover, .notchGearClick],
    "reg076": [.notchHover, .notchGearClick, .routedSettingsClick],
    "menu-settings": [.statusItemPress, .routedMenuItemClick],
    "settings-close-focus": [.notchHover, .notchGearClick],
    "settings-scroll": [.notchHover, .notchGearClick, .settingsScroll],
    "settings-size": [.notchHover, .notchGearClick],
    "reg-t155": [.notchHover, .notchGearClick, .routedSettingsClick, .keyboard, .activationRequest],
    "cursor-authority": [],
    "shelf-hotkey": [.notchHover, .shelfPasteHotkey],
    "activation": [.notchHover, .notchGearClick, .activationRequest],
    "preflight": [],
]

/// A Stage host (`GLANCE_STAGE=1`): a hidden macOS test session with no Accessibility grant, so
/// the system-hosted status menu cannot be pressed or read through AX there.
let stageHost = ProcessInfo.processInfo.environment["GLANCE_STAGE"] == "1"

/// The user paths a scenario must exercise on this host.
func declaredPaths(_ scenario: String) -> Set<ScenarioPath> {
    if stageHost && scenario == "menu-settings" {
        return [.statusItemInProcessPress, .menuKeyboardSelect]
    }
    return scenarioPaths[scenario] ?? []
}

enum SafetyChange: String {
    case none, user, harness
}

/// Pure attribution: a front-app change to the test build/peer is always a harness violation.
/// A change to any other app is user-caused only when HID input reset during the step; with no
/// HID input it is a harness violation. A real-cursor move follows the same HID rule.
func attributeFrontChange(beforePID: Int32, beforeBundle: String,
                          afterPID: Int32, afterBundle: String,
                          testPIDs: Set<Int32>, idleReset: Bool) -> SafetyChange {
    if beforePID == afterPID && beforeBundle == afterBundle { return .none }
    if testPIDs.contains(afterPID) || afterBundle.hasPrefix("com.heyimteee.glance.dev") {
        return .harness
    }
    return idleReset ? .user : .harness
}

func attributeCursorChange(moved: Bool, idleReset: Bool) -> SafetyChange {
    if !moved { return .none }
    return idleReset ? .user : .harness
}

/// The listen-only detector is authoritative when it is running. Only a hardware HID event
/// (`eventSourceUnixProcessID == 0`) can prove the user acted; any process-posted event
/// (`pid != 0`) is a harness bug, even when hardware input also arrived. A cursor move needs a
/// hardware movement event that ends within 3 px of the new position.
func attributeCursorWithDetector(moved: Bool, movementMatches: Bool,
                                 processPosted: Bool) -> SafetyChange {
    if processPosted { return .harness }
    if !moved { return .none }
    return movementMatches ? .user : .harness
}

func attributeFrontWithDetector(changed: Bool, foreignInput: Bool,
                                processPosted: Bool) -> SafetyChange {
    if !changed { return .none }
    if processPosted { return .harness }
    return foreignInput ? .user : .harness
}

struct DetectorEvent {
    let ts: Double
    let x: Double
    let y: Double
    let type: Int
    let pid: Int32
}

let movementTypes: Set<Int> = [5, 6, 7, 27] // moved, left/right/other dragged
let frontInputTypes: Set<Int> = [1, 2, 3, 4, 10, 11, 12, 25, 26]

/// Cursor attribution from the detector's events, plus the number of real hardware events.
/// Process-posted events (`pid != 0`) are never proof and make the attempt a harness violation;
/// only `pid == 0` hardware movement that ends within 3 px of the new cursor counts.
func attributeCursorFromEvents(events: [DetectorEvent], moved: Bool,
                               cursorNow: CGPoint?) -> (SafetyChange, Int) {
    let hardware = events.filter { $0.pid == 0 }
    let processPosted = events.contains { $0.pid != 0 }
    let movementMatches: Bool = {
        guard let cursorNow else { return false }
        return hardware.contains { event in
            movementTypes.contains(event.type)
                && hypot(event.x - cursorNow.x, event.y - cursorNow.y) <= 3.0
        }
    }()
    return (attributeCursorWithDetector(moved: moved, movementMatches: movementMatches,
                                        processPosted: processPosted), hardware.count)
}

/// Front-app attribution from the detector's events, plus the number of hardware events.
/// A bare movement cannot change the front app; only a hardware click/key counts as proof.
func attributeFrontFromEvents(events: [DetectorEvent], changed: Bool) -> (SafetyChange, Int) {
    let hardware = events.filter { $0.pid == 0 }
    let processPosted = events.contains { $0.pid != 0 }
    let input = hardware.contains { frontInputTypes.contains($0.type) }
    return (attributeFrontWithDetector(changed: changed, foreignInput: input,
                                       processPosted: processPosted), hardware.count)
}

func readDetectorEvents(_ path: String) -> [DetectorEvent] {
    guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return [] }
    return text.split(separator: "\n").compactMap { line in
        guard let data = String(line).data(using: .utf8),
              let raw = try? JSONSerialization.jsonObject(with: data),
              let object = raw as? [String: Any],
              let ts = object["ts"] as? NSNumber,
              let x = object["x"] as? NSNumber,
              let y = object["y"] as? NSNumber,
              let type = object["type"] as? NSNumber,
              let pid = object["pid"] as? NSNumber else { return nil }
        return DetectorEvent(ts: ts.doubleValue, x: x.doubleValue, y: y.doubleValue,
                             type: type.intValue, pid: pid.int32Value)
    }
}

func safetySelfTest() -> Bool {
    let testPID: Int32 = 42
    let cursorNow = CGPoint(x: 100, y: 200)
    let hardwareMove = DetectorEvent(ts: 10, x: 100, y: 200, type: 5, pid: 0)
    let hardwareFar = DetectorEvent(ts: 10, x: 140, y: 200, type: 5, pid: 0)
    let syntheticMove = DetectorEvent(ts: 10, x: 100, y: 200, type: 5, pid: 77)
    let hardwareClick = DetectorEvent(ts: 10, x: 10, y: 10, type: 1, pid: 0)
    let syntheticClick = DetectorEvent(ts: 10, x: 10, y: 10, type: 1, pid: 77)
    let processMove = attributeCursorFromEvents(events: [syntheticMove], moved: true,
                                                cursorNow: cursorNow)
    let processAndHardware = attributeCursorFromEvents(
        events: [syntheticMove, hardwareMove], moved: true, cursorNow: cursorNow)
    let hardwareMoveResult = attributeCursorFromEvents(events: [hardwareMove], moved: true,
                                                       cursorNow: cursorNow)
    let hardwareFarResult = attributeCursorFromEvents(events: [hardwareFar], moved: true,
                                                      cursorNow: cursorNow)
    let processNoMove = attributeCursorFromEvents(events: [syntheticClick], moved: false,
                                                  cursorNow: nil)
    let frontProcess = attributeFrontFromEvents(events: [syntheticClick], changed: true)
    let frontHardware = attributeFrontFromEvents(events: [hardwareClick], changed: true)
    let cases: [(String, SafetyChange)] = [
        ("none", attributeFrontChange(beforePID: 1, beforeBundle: "com.apple.finder",
                                      afterPID: 1, afterBundle: "com.apple.finder",
                                      testPIDs: [testPID], idleReset: false)),
        ("test-build", attributeFrontChange(beforePID: 1, beforeBundle: "com.apple.finder",
                                            afterPID: testPID, afterBundle: "com.heyimteee.glance.dev",
                                            testPIDs: [testPID], idleReset: true)),
        ("peer", attributeFrontChange(beforePID: 1, beforeBundle: "com.apple.finder",
                                      afterPID: 7, afterBundle: "com.heyimteee.glance.dev.peer",
                                      testPIDs: [testPID], idleReset: true)),
        ("user-front", attributeFrontChange(beforePID: 1, beforeBundle: "com.apple.finder",
                                            afterPID: 2, afterBundle: "com.hnc.Discord",
                                            testPIDs: [testPID], idleReset: true)),
        ("harness-front", attributeFrontChange(beforePID: 1, beforeBundle: "com.apple.finder",
                                               afterPID: 2, afterBundle: "com.hnc.Discord",
                                               testPIDs: [testPID], idleReset: false)),
        ("user-cursor", attributeCursorChange(moved: true, idleReset: true)),
        ("harness-cursor", attributeCursorChange(moved: true, idleReset: false)),
        ("detector-user", attributeCursorWithDetector(moved: true, movementMatches: true,
                                                      processPosted: false)),
        ("detector-move-no-match", attributeCursorWithDetector(moved: true,
                                                               movementMatches: false,
                                                               processPosted: false)),
        ("detector-process-posted", attributeCursorWithDetector(moved: true,
                                                                movementMatches: true,
                                                                processPosted: true)),
        ("detector-front-user", attributeFrontWithDetector(changed: true, foreignInput: true,
                                                           processPosted: false)),
        ("detector-front-none", attributeFrontWithDetector(changed: true, foreignInput: false,
                                                           processPosted: false)),
        ("detector-process-move", processMove.0),
        ("detector-process-and-hardware", processAndHardware.0),
        ("detector-hardware-move", hardwareMoveResult.0),
        ("detector-hardware-far", hardwareFarResult.0),
        ("detector-process-posted-no-move", processNoMove.0),
        ("detector-front-process", frontProcess.0),
        ("detector-front-hardware", frontHardware.0),
    ]
    let expected: [SafetyChange] = [.none, .harness, .harness, .user, .harness, .user, .harness,
                                    .user, .harness, .harness, .user, .harness,
                                    .harness, .harness, .user, .harness, .harness, .harness, .user]
    for (index, item) in cases.enumerated() where item.1 != expected[index] {
        print("FAIL safety_self_test case=\(item.0) got=\(item.1.rawValue)")
        return false
    }
    if processMove.1 != 0 || processAndHardware.1 != 1 || hardwareMoveResult.1 != 1
        || hardwareFarResult.1 != 1 || frontHardware.1 != 1 {
        print("FAIL safety_self_test case=hardware-count process=\(processMove.1) "
            + "mixed=\(processAndHardware.1) hardware=\(hardwareMoveResult.1) "
            + "far=\(hardwareFarResult.1) front=\(frontHardware.1)")
        return false
    }
    print("PASS safety_self_test cases=\(cases.count)")
    return true
}

final class VSRunner {
    let session: VSSession
    let driver: VSDriver
    let settingsQa: Bool
    var checks: [VSCheck] = []
    var logOffset: UInt64 = 0
    var paths: Set<ScenarioPath> = []
    let startRealCursor: CGPoint?
    let startFront: String?
    let startFrontPID: Int32
    let startFrontBundle: String
    let startHIDIdle: Double
    let safetyLogOffset: UInt64
    let startWall: Date
    let detectorPath: String?

    func record(_ path: ScenarioPath) { paths.insert(path) }

    init(session: VSSession, settingsQa: Bool = true) {
        self.session = session
        self.driver = VSDriver(session: session)
        self.settingsQa = settingsQa
        let focus = focusObject()
        let environment = ProcessInfo.processInfo.environment
        self.startRealCursor = CGEvent(source: nil)?.location
        self.startFront = environment["VSESSION_BASELINE_FRONT"] ?? focus["front"] as? String
        self.startFrontPID = environment["VSESSION_BASELINE_FRONT_PID"].flatMap(Int32.init)
            ?? (focus["front_pid"] as? NSNumber)?.int32Value ?? 0
        self.startFrontBundle = environment["VSESSION_BASELINE_FRONT_BUNDLE"]
            ?? focus["front_bundle"] as? String ?? "?"
        self.startHIDIdle = (focus["hid_idle_seconds"] as? NSNumber)?.doubleValue ?? 0
        self.startWall = environment["GLANCE_STAGE_STARTED_MS"]
            .flatMap(Double.init)
            .map { Date(timeIntervalSince1970: $0 / 1000.0) } ?? Date()
        self.detectorPath = environment["GLANCE_USER_INPUT_WATCH"]
        self.safetyLogOffset = ((try? FileManager.default.attributesOfItem(atPath: session.logPath))?[.size] as? NSNumber)?.uint64Value ?? 0
        logOffset = ((try? FileManager.default.attributesOfItem(atPath: session.logPath))?[.size] as? NSNumber)?.uint64Value ?? 0
    }

    /// Attribute changes inside this scenario. Only an unchanged real cursor and front app may
    /// pass. A change is the user's only with `pid == 0` hardware detector proof; any
    /// process-posted event (`pid != 0`) is a harness violation, even when hardware input also
    /// arrived. Without the detector, the old strict HIDIdleTime attribution stays in place and
    /// the runner/soak never accept it as an excuse.
    func finishSafetyChecks() {
        let focus = focusObject()
        let idleNow = (focus["hid_idle_seconds"] as? NSNumber)?.doubleValue ?? 0
        // HIDIdleTime is reset by our own synthetic events, so it cannot attribute a change.
        // The listen-only detector is the authoritative source; without it the old strict
        // attribution stays in place.
        let dylibEvents = userInputCountSinceStart()
        let detectorAvailable = detectorPath.map { FileManager.default.fileExists(atPath: $0) } ?? false
        let detectorEvents: [DetectorEvent] = {
            guard let path = detectorPath else { return [] }
            let now = Date().timeIntervalSince1970
            return readDetectorEvents(path).filter {
                $0.ts >= startWall.timeIntervalSince1970 && $0.ts <= now
            }
        }()
        let cursorNow = CGEvent(source: nil)?.location
        let cursorMoved = cursorNow != startRealCursor
        let cursorChange: SafetyChange
        let hardwareEvents: Int
        if detectorAvailable {
            let result = attributeCursorFromEvents(events: detectorEvents, moved: cursorMoved,
                                                   cursorNow: cursorNow)
            cursorChange = result.0
            hardwareEvents = result.1
        } else {
            cursorChange = attributeCursorChange(moved: cursorMoved, idleReset: dylibEvents > 0)
            hardwareEvents = dylibEvents
        }
        let realEvents = hardwareEvents
        check("real_cursor_unchanged", cursorChange == .none,
              ["before": startRealCursor.map { [$0.x, $0.y] } ?? [],
               "after": cursorNow.map { [$0.x, $0.y] } ?? [],
               "attribution": cursorChange.rawValue, "hid_idle": idleNow,
               "real_events": realEvents,
               "user_input_source": detectorAvailable ? "detector" : "dylib"])
        if cursorChange == .user {
            check("user_activity_attributed", true,
                  ["kind": "real_cursor", "before": startRealCursor.map { [$0.x, $0.y] } ?? [],
                   "after": cursorNow.map { [$0.x, $0.y] } ?? [], "hid_idle": idleNow,
                   "real_events": realEvents])
        }
        let frontPID = (focus["front_pid"] as? NSNumber)?.int32Value ?? 0
        let frontBundle = focus["front_bundle"] as? String ?? "?"
        let frontChanged = !(frontPID == startFrontPID && frontBundle == startFrontBundle)
        let frontChange: SafetyChange
        let frontRealEvents: Int
        if !frontChanged {
            frontChange = .none
            frontRealEvents = realEvents
        } else if [session.pid].contains(frontPID) || frontBundle.hasPrefix("com.heyimteee.glance.dev") {
            frontChange = .harness
            frontRealEvents = realEvents
        } else if detectorAvailable {
            let result = attributeFrontFromEvents(events: detectorEvents, changed: true)
            frontChange = result.0
            frontRealEvents = result.1
        } else {
            frontChange = attributeFrontChange(beforePID: startFrontPID,
                                               beforeBundle: startFrontBundle,
                                               afterPID: frontPID, afterBundle: frontBundle,
                                               testPIDs: [session.pid], idleReset: dylibEvents > 0)
            frontRealEvents = realEvents
        }
        check("front_app_unchanged", frontChange == .none,
              ["before": startFront ?? "?", "after": focus["front"] as? String ?? "?",
               "before_pid": startFrontPID, "after_pid": frontPID,
               "before_bundle": startFrontBundle, "after_bundle": frontBundle,
               "attribution": frontChange.rawValue, "hid_idle": idleNow,
               "real_events": frontRealEvents,
               "user_input_source": detectorAvailable ? "detector" : "dylib"])
        if frontChange == .user {
            check("user_activity_attributed", true,
                  ["kind": "front_app", "before": startFrontBundle,
                   "after": frontBundle, "hid_idle": idleNow, "real_events": frontRealEvents])
        }
    }

    func check(_ id: String, _ ok: Bool, _ detail: [String: Any] = [:]) {
        checks.append(VSCheck(id: id, ok: ok, detail: detail))
        print("\(ok ? "PASS" : "FAIL") \(id) \(jsonString(detail))")
    }

    func sleep(_ seconds: Double) { Thread.sleep(forTimeInterval: seconds) }

    func userInputCountSinceStart() -> Int {
        let (lines, _) = logLines(session.logPath, from: safetyLogOffset)
        return lines.filter {
            let event = $0["event"] as? String ?? ""
            return event == "global_monitor_dropped_untagged" || event.hasPrefix("drop_real")
        }.count
    }

    func windows() -> [VSWindow] { windowList(pid: session.pid, onscreenOnly: false) }

    func stateWindows() -> [[String: Any]] {
        (state()["windows"] as? [[String: Any]]) ?? []
    }

    func expanded() -> Bool {
        stateWindows().contains { entry in
            guard let frame = entry["frame"] as? String,
                  ((entry["visible"] as? NSNumber)?.boolValue ?? false),
                  ((entry["alpha"] as? NSNumber)?.doubleValue ?? 0) > 0 else { return false }
            return frame.contains("680, 220")
        }
    }

    func settingsWindowEntry() -> [String: Any]? {
        stateWindows().first { ($0["class"] as? String) == "GlanceSettingsWindow" }
    }

    func settingsOpen(requireKey: Bool = true) -> Bool {
        guard let entry = settingsWindowEntry(),
              let text = entry["frame"] as? String,
              let width = entry["window"] as? NSNumber, width.intValue > 0,
              ((entry["visible"] as? NSNumber)?.boolValue ?? false),
              ((entry["alpha"] as? NSNumber)?.doubleValue ?? 0) > 0 else { return false }
        let numbers = text.split(whereSeparator: { !"0123456789.-".contains($0) })
            .compactMap { Double($0) }
        guard numbers.count >= 4, numbers[2] >= 700, numbers[3] >= 200 else { return false }
        guard requireKey else { return true }
        guard let key = state()["key_window"] as? NSNumber,
              key.intValue == width.intValue else { return false }
        return true
    }

    func waitFor(_ timeout: Double = 1.5, _ predicate: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if predicate() { return true }
            Thread.sleep(forTimeInterval: 0.025)
        }
        return predicate()
    }

    func belowWallpaper() -> (Bool, [String: Any]) {
        guard let lowest = lowestWallpaperLayer() else {
            return (false, ["reason": "no_wallpaper"])
        }
        var bad: [[String: Any]] = []
        let testWindows = windows().filter { $0.number > 0 && $0.number < Int(UInt32.max) }
        for window in testWindows {
            if window.layer >= lowest {
                bad.append(["id": window.number, "layer": window.layer, "lowest": lowest])
            }
        }
        return (bad.isEmpty && !testWindows.isEmpty,
                ["lowest": lowest, "windows": testWindows.count, "bad": bad])
    }

    func unroutable() -> (Bool, [String: Any]) {
        var leaks: [[String: Any]] = []
        var samples = 0
        // ADR 0013: with parallel sibling slots, WindowServer answering with ANY hidden-band
        // window (any owner pid) at our points is a leak; the old own-pid check let a sibling
        // at the same point mask a real leak. Record the owner pid and layer either way.
        let hiddenBase = Int(CGWindowLevelForKey(.minimumWindow))
        // Use the app's in-process frames: hidden windows are absent from the WindowServer
        // on-screen list by construction.
        for entry in stateWindows() {
            guard let windowNumber = (entry["window"] as? NSNumber)?.intValue,
                  windowNumber > 0, windowNumber < Int(UInt32.max),
                  let frameText = entry["frame"] as? String else { continue }
            let numbers = frameText.split(whereSeparator: { !"0123456789.-".contains($0) })
                .compactMap { Double($0) }
            guard numbers.count >= 4 else { continue }
            let x = numbers[0], y = numbers[1], w = numbers[2], h = numbers[3]
            // AppKit frame -> WindowServer top-left.
            let top = screenPointSize().height - (y + h)
            for fx in [0.1, 0.5, 0.9] {
                for fy in [0.1, 0.5, 0.9] {
                    let point = CGPoint(x: x + w * fx, y: top + h * fy)
                    samples += 1
                    if let route = driver.route(point),
                       route.pid == session.pid || (route.layer >= hiddenBase && route.layer < hiddenBase + 16) {
                        leaks.append(["window": windowNumber, "x": point.x, "y": point.y,
                                      "owner": route.pid, "layer": route.layer])
                    }
                }
            }
        }
        return (leaks.isEmpty && samples > 0, ["samples": samples, "leaks": leaks])
    }

    func notchHover() {
        record(.notchHover)
        _ = try? driver.move(to: CGPoint(x: 900, y: 600), steps: 4)
        _ = try? driver.move(to: CGPoint(x: 900, y: 8), steps: 20)
    }

    func waitForUserQuiet(_ seconds: Double = 0.35, timeout: Double = 3.0) -> Bool {
        waitFor(timeout) { hidIdleSeconds() > seconds }
    }

    func hoverUntilExpanded() -> Bool {
        for attempt in 0..<3 {
            notchHover()
            if waitFor(0.6, { self.expanded() }) { return true }
            _ = try? driver.move(to: CGPoint(x: 900, y: 600), steps: 6)
            Thread.sleep(forTimeInterval: 0.25)
            _ = attempt
        }
        return false
    }

    func gearClick() {
        record(.notchGearClick)
        _ = try? driver.click(CGPoint(x: 1146, y: 26), steps: 10, right: false, clicks: 1)
    }

    /// The last Rune region trace. The expanded band is published from Rune's draw path, so this
    /// is the same signal a visible user gets when the gear has been drawn.
    func lastRegionsLine() -> String {
        guard let text = try? String(contentsOfFile: session.runDir + "/app.log",
                                     encoding: .utf8) else { return "" }
        return text.split(separator: "\n")
            .filter { $0.contains("source=regions") }
            .last.map(String.init) ?? ""
    }

    /// Wait for the grow spring a real user sees, not for the product to become correct.
    func waitForExpandedRegions(_ timeout: TimeInterval = 2.0) -> Bool {
        waitFor(timeout) { self.lastRegionsLine().contains("regions=[[20.0") }
    }

    func openSettingsViaGear(requireKey: Bool = true) -> Bool {
        if !expanded() {
            notchHover()
            guard waitFor(2.0, { self.expanded() }) else { return false }
        }
        guard waitForExpandedRegions() else { return false }
        gearClick()
        return waitFor(3.0) { self.settingsOpen(requireKey: requireKey) }
    }

    func ensureInactiveForUserOpen() -> Bool {
        _ = command("resign")
        return waitFor(1.0) {
            (self.state()["active"] as? Bool) == false
        }
    }

    func activateForHiddenRoute() -> Bool {
        _ = command("activate")
        return waitFor(1.0) {
            (self.state()["active"] as? Bool) == true
        }
    }

    /// Click harmless page header chrome inside Settings so the product's non-key click handover
    /// (#155) grants key focus without changing any control value or dragging the titlebar.
    func clickSettingsBodyToKey(recordPath: Bool = true) -> Bool {
        guard let frame = settingsWindowFrame(), frame.count == 4 else { return false }
        let top = screenPointSize().height - (frame[1].doubleValue + frame[3].doubleValue)
        let point = CGPoint(x: frame[0].doubleValue + frame[2].doubleValue * 0.5, y: top + 44)
        if recordPath { record(.routedSettingsClick) }
        _ = try? driver.click(point, steps: 4, right: false, clicks: 1)
        return true
    }

    /// Assert the shipped #155 non-key open rule: opening Settings while another app is in front
    /// must neither activate Glance nor make any Glance window key (even after `makeKeyDeferred:`).
    func verifyNonKeySettingsOpen() -> Int {
        sleep(0.35)
        let openState = state()
        let openActive = openState["active"] as? Bool ?? true
        let openKey = (openState["key_window"] as? NSNumber)?.intValue ?? 0
        let settingsWindow = (settingsWindowEntry()?["window"] as? NSNumber)?.intValue ?? 0
        check("settings_open_stays_non_key",
              !openActive && openKey == 0 && settingsWindow != 0,
              ["active": openActive, "key_window": openKey, "settings_window": settingsWindow])
        return settingsWindow
    }

    func prepareForNextChainedScenario() {
        if settingsOpen(requireKey: false) {
            let keyWindow = (state()["key_window"] as? NSNumber)?.intValue ?? 0
            if keyWindow == 0 {
                _ = activateForHiddenRoute()
                _ = clickSettingsBodyToKey(recordPath: false)
                _ = waitFor(1.5) {
                    ((self.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
                }
            }
            _ = try? driver.key(53, flags: [])
            _ = waitFor(1.5) { !self.settingsOpen(requireKey: false) }
        } else {
            _ = try? driver.key(53, flags: [])
        }
        _ = try? driver.move(to: CGPoint(x: 900, y: 600), steps: 8)
        if !settingsQa {
            _ = ensureInactiveForUserOpen()
        }
        sleep(0.35)
    }

    /// Capture the notch only after two consecutive own-window captures are byte-identical,
    /// so a mid-animation frame can never enter the audit set. The pair is
    /// captured close in time (0.1 s) so a per-second clock tick or synth
    /// animation phase does not straddle nearly every pair, and the retry
    /// cap is wide enough for the pair to land in a settled phase; the
    /// byte-identical requirement itself is unchanged.
    func captureSettledNotch(_ finalDir: String) -> [[String: Any]] {
        for attempt in 0..<16 {
            let aDir = finalDir + "-a\(attempt)"
            let bDir = finalDir + "-b\(attempt)"
            let a = (try? driver.capture(aDir)) ?? [:]
            sleep(0.1)
            let b = (try? driver.capture(bDir)) ?? [:]
            let aCaps = a["captures"] as? [[String: Any]] ?? []
            let bCaps = b["captures"] as? [[String: Any]] ?? []
            guard let aPanel = aCaps.first(where: {
                (($0["width"] as? NSNumber)?.intValue ?? 0) >= 1000 &&
                (($0["ok"] as? NSNumber)?.boolValue ?? false)
            }), let aPath = aPanel["path"] as? String,
               let wid = (aPanel["window"] as? NSNumber)?.intValue,
               let bPanel = bCaps.first(where: {
                   (($0["window"] as? NSNumber)?.intValue ?? -1) == wid &&
                   (($0["ok"] as? NSNumber)?.boolValue ?? false)
               }), let bPath = bPanel["path"] as? String,
               let aData = try? Data(contentsOf: URL(fileURLWithPath: aPath)),
               let bData = try? Data(contentsOf: URL(fileURLWithPath: bPath)),
               aData == bData else {
                sleep(0.5)
                continue
            }
            let dest = URL(fileURLWithPath: finalDir)
            try? FileManager.default.createDirectory(at: dest, withIntermediateDirectories: true)
            let name = URL(fileURLWithPath: bPath).lastPathComponent
            let finalPath = dest.appendingPathComponent(name).path
            try? FileManager.default.removeItem(atPath: finalPath)
            try? FileManager.default.copyItem(atPath: bPath, toPath: finalPath)
            var entry = bPanel
            entry["path"] = finalPath
            return [entry]
        }
        return []
    }

    // REG-T104-1: see docs/regressions.md
    /// An opaque capture certifies content only when it also carries structure. A blank window is
    /// fully opaque (coverage 1.0) but has zero luminance variance; opacity alone must not pass.
    /// The thresholds sit far below a real Settings page and far above a solid fill: the measured
    /// hidden Settings capture is coverage 1.00, luminance 20.2, stddev 29.0, while a blank
    /// opaque window is coverage 1.00, luminance 255, stddev 0.
    func captureHasContent(
        _ capture: [String: Any],
        minCoverage: Double = 0.99,
        minLuminance: Double = 4.0,
        minStddev: Double = 3.0,
        minWidth: Int = 100,
        minHeight: Int = 100
    ) -> Bool {
        guard (capture["ok"] as? NSNumber)?.boolValue == true else { return false }
        let coverage = (capture["coverage"] as? NSNumber)?.doubleValue ?? 0
        let luminance = (capture["luminance"] as? NSNumber)?.doubleValue ?? 0
        let stddev = (capture["stddev"] as? NSNumber)?.doubleValue ?? 0
        let width = (capture["width"] as? NSNumber)?.intValue ?? 0
        let height = (capture["height"] as? NSNumber)?.intValue ?? 0
        return coverage >= minCoverage && luminance >= minLuminance && stddev >= minStddev &&
            width >= minWidth && height >= minHeight
    }

    func statusMenuSettingsFrame() -> CGRect? {
        guard let bar = axExtrasMenuBar(session.pid) else { return nil }
        var found: CGRect?
        _ = axWalk(bar) { element, _ in
            if axString(element, "AXRole") == "AXMenuItem" &&
                axLabel(element).localizedCaseInsensitiveContains("Settings") {
                found = axFrame(element)
                return true
            }
            return false
        }
        return found
    }

    func statusMenuWindows() -> Int {
        // The status menu is a system-owned layer above 50, not an app-owned window.
        windowList(pid: nil, onscreenOnly: false).filter { $0.layer > 50 && $0.onscreen }.count
    }

    /// The test build's status extra can be pushed behind the notch by menu-bar overflow when
    /// the user's own Glance is also running. Report that as an environment limit, not a
    /// product failure; AX position/size are top-left, NSScreen auxiliary areas are AppKit.
    func statusItemEnvironment(pid: Int32) -> (visible: Bool, frame: CGRect?, right: CGRect?, reason: String) {
        let frame = axExtrasItem(pid).flatMap { axFrame($0) }
        guard let screen = NSScreen.screens.first else {
            return (false, frame, nil, "no screen")
        }
        let height = screen.frame.height
        let area = screen.auxiliaryTopRightArea
        let right = area.map {
            CGRect(x: $0.minX, y: height - $0.maxY, width: $0.width, height: $0.height)
        } ?? CGRect(x: 0, y: 0, width: screen.frame.width, height: 40)
        guard let f = frame, f.width > 0, f.height > 0 else {
            return (false, frame, right, "no AX frame")
        }
        let visible = f.midX >= right.minX && f.midX <= right.maxX
            && f.midY >= right.minY - 1 && f.midY <= right.maxY + 1
        return (visible, f, right, visible ? "" : "outside right menu-bar area")
    }

    /// Stage host: no Accessibility grant exists, and the hidden-tier dylib drops real input that
    /// reaches this app (a real click on the status item lands on its in-app status-bar window).
    /// So the status item's own button is pressed in-process (`status-press`: opens the real
    /// menu, invokes no item; the in-process counterpart of the console's AX press), then the item
    /// is chosen with the driver's tagged keys: type-select "settings", Return. No direct action.
    func openSettingsViaStageStatusMenu() -> Bool {
        _ = command("activate")
        let press = command("status-press")
        let pressed = ((press["result"] as? [String: Any])?["pressed"] as? Bool) ?? false
        record(.statusItemInProcessPress)
        Thread.sleep(forTimeInterval: 0.8)
        // US virtual key codes for "settings" (type-select is case-insensitive), then Return.
        let typeSelect: [UInt16] = [1, 14, 17, 17, 34, 45, 5, 1]
        var keysOK = true
        for code in typeSelect {
            if (try? driver.key(code, flags: [])) == nil { keysOK = false }
            Thread.sleep(forTimeInterval: 0.05)
        }
        Thread.sleep(forTimeInterval: 0.3)
        if (try? driver.key(36, flags: [])) == nil { keysOK = false }
        record(.menuKeyboardSelect)
        check("stage_status_menu_sequence_delivered", pressed && keysOK,
              ["status_press": press["result"] ?? "?", "tagged_keys_ok": keysOK])
        return waitFor(3.0) { self.settingsOpen() }
    }

    func openSettingsViaStatusMenu() -> Bool {
        if stageHost { return openSettingsViaStageStatusMenu() }
        // Real user path: activate the menu-bar app (setup), AX-press its own system-hosted
        // menu extra, then inject a routed click on the Settings… item. No direct menu action.
        // A user working in another menu bar can transiently dismiss the extra's menu; retry
        // the same real path instead of turning that into a harness flake.
        var pressed: [String: Any] = [:]
        var barChildren = -1
        var frameReady = false
        var menuWindows = 0
        var axResult = 0
        var environmentHidden = false
        var environmentDetail: [String: Any] = [:]
        for _ in 0..<3 {
            _ = waitForUserQuiet()
            _ = command("activate")
            pressed = axPressExtras(session.pid)
            let bar = axExtrasMenuBar(session.pid)
            barChildren = bar.map { axChildren($0).count } ?? -1
            frameReady = waitFor(2.0, { self.statusMenuSettingsFrame() != nil })
            menuWindows = self.statusMenuWindows()
            let raw = pressed["result"]
            axResult = (raw as? NSNumber)?.intValue ?? (raw as? Int) ?? 0
            let env = self.statusItemEnvironment(pid: session.pid)
            environmentHidden = !env.visible
            environmentDetail = [
                "status_item_frame": env.frame.map { [$0.minX, $0.minY, $0.width, $0.height] } ?? "none",
                "status_item_visible": env.visible,
                "menu_bar_right": env.right.map { [$0.minX, $0.minY, $0.width, $0.height] } ?? "none",
                "environment": env.visible ? "visible" : "status item hidden: \(env.reason)",
            ]
            if frameReady, menuWindows > 0, (axResult == -25204 || axResult == 0),
               self.statusMenuSettingsFrame() != nil {
                break
            }
            Thread.sleep(forTimeInterval: 0.5)
        }
        // In the hidden tier the hidden app's system status-menu window is not reported as an
        // onscreen CGWindow even though the AX menu item is present and the real click opens
        // Settings. That is an environment limit, not a product failure (5/5 observed 2026-12-05).
        let hiddenMenuEnvironment = frameReady && menuWindows == 0 && session.hidden
        let setupOK = (frameReady && menuWindows > 0) || environmentHidden || hiddenMenuEnvironment
        let semanticsOK = setupOK && (environmentHidden || hiddenMenuEnvironment
            || (axResult == -25204 || axResult == 0))
        var setupDetail: [String: Any] = [
            "ax_result": pressed["result"] ?? "?", "bar_children": barChildren,
            "menu_windows": menuWindows,
            "menu_frame": frameReady,
        ]
        setupDetail.merge(environmentDetail) { _, new in new }
        if hiddenMenuEnvironment && (setupDetail["environment"] as? String) == "visible" {
            setupDetail["environment"] =
                "hidden-tier status menu window offscreen (AX menu item frame present)"
        }
        check("setup_status_menu_opened", setupOK, setupDetail)
        check("status_item_press_semantics", semanticsOK, setupDetail)
        if environmentHidden {
            // The extra is not displayable (notch/overflow), so the routed menu-item click CANNOT be
            // exercised here. Never substitute a direct action and record the path as exercised:
            // report it as not exercised so the scenario fails honestly with the environment reason
            // (the operator must make the test item visible; the user's apps are never touched).
            check("routed_menu_item_click_exercised", false, environmentDetail.merging(
                ["reason": "status item not displayable; direct action not accepted as the real path"]) { _, new in new })
            return false
        }
        guard frameReady, let frame = statusMenuSettingsFrame() else { return false }
        record(.statusItemPress)
        record(.routedMenuItemClick)
        _ = try? driver.click(CGPoint(x: frame.midX, y: frame.midY), steps: 1,
                              right: false, clicks: 1)
        return waitFor(3.0) { self.settingsOpen() }
    }

    /// In-process AppKit AX dump. The external AX server does not see the hidden Settings
    /// window after a gear reveal; the dylib's NSAccessibility walk does.
    func inProcessAX() -> [[String: Any]] {
        (command("ax-dump")["result"] as? [[String: Any]]) ?? []
    }

    /// The page-shell scroll view that receives the routed wheel event, from the dylib's
    /// in-process view walk. It is the first page scroll with overflow; the sidebar and the
    /// larger cached content pane are not the routed target.
    func settingsPageScroll() -> (y: Double, maxY: Double)? {
        guard let shell = settingsPageShell(),
              let y = (shell["offset_y"] as? NSNumber)?.doubleValue,
              let maxY = (shell["max_y"] as? NSNumber)?.doubleValue, maxY > 0 else { return nil }
        return (y, maxY)
    }

    /// The page shell even when the page fits (max_y == 0). At the 720×620 default the general
    /// page is 559 pt in a 564 pt clip, so a correct build has a page shell but no page scroll;
    /// the scroll scenario must be able to prove that instead of treating it as a setup failure.
    func settingsPageShell() -> [String: Any]? {
        let entries = (command("scroll-state")["result"] as? [[String: Any]]) ?? []
        return entries.first {
            (($0["x"] as? NSNumber)?.doubleValue ?? 0) > 240 &&
            ($0["max_y"] as? NSNumber) != nil
        }
    }

    func privatePaste(_ text: String) -> [String: Any] {
        command("private-paste \(text)")
    }

    func hotkeyRecords() -> [[String: Any]] {
        (command("hotkey-state")["result"] as? [[String: Any]]) ?? []
    }

    func hotkeyActiveCount() -> Int {
        hotkeyRecords().filter {
            ($0["active"] as? NSNumber)?.boolValue == true
        }.count
    }

    func hotkeyPaste() {
        record(.shelfPasteHotkey)
        _ = try? driver.key(9, flags: [.maskCommand])
    }

    func shelfTextStaged(_ text: String) -> Bool {
        let path = session.dataDir + "/shelf.json"
        guard let data = FileManager.default.contents(atPath: path),
              let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let items = object["items"] as? [[String: Any]] else { return false }
        return items.contains { ($0["text"] as? String) == text }
    }

    func scrollSettingsPage(dy: Int32, at point: CGPoint) {
        record(.settingsScroll)
        _ = try? driver.scroll(dx: 0, dy: dy, at: point)
    }

    func state() -> [String: Any] {
        (try? sendCommand(session, "state", timeout: 5))?["result"] as? [String: Any] ?? [:]
    }

    func command(_ line: String) -> [String: Any] {
        (try? sendCommand(session, line, timeout: 5)) ?? [:]
    }

    func menuAction(_ item: String) -> [String: Any] {
        let reply = command("menu-action \(item)")
        let result = reply["result"] as? [String: Any] ?? [:]
        return ["ok": (result["invoked"] as? NSNumber)?.boolValue ?? false,
                "result": result]
    }

    func events(after offset: UInt64) -> [[String: Any]] {
        logLines(session.logPath, from: offset).lines
    }

    func markLog() { logOffset = logLines(session.logPath, from: 0).next }

    /// Current end of the dylib event log, for scoping an assertion to one action.
    func logNext() -> UInt64 { logLines(session.logPath, from: 0).next }

    func configValue(_ key: String) -> String? {
        let path = URL(fileURLWithPath: session.dataDir).appendingPathComponent("config.toml").path
        guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return nil }
        for line in text.split(separator: "\n") where line.hasPrefix(key) {
            let parts = line.split(separator: "=", maxSplits: 1)
            if parts.count == 2 {
                return parts[1].trimmingCharacters(in: .whitespaces)
            }
        }
        return nil
    }

    func settingsWindowFrame() -> [NSNumber]? {
        guard let entry = stateWindows().first(where: {
            ($0["class"] as? String) == "GlanceSettingsWindow"
        }), let text = entry["frame"] as? String else { return nil }
        let numbers = text.split(whereSeparator: { !"0123456789.-".contains($0) })
            .compactMap { Double($0) }
        return numbers.count >= 4 ? numbers.map { NSNumber(value: $0) } : nil
    }

    /// The last `settings.geometry` record from the product log. This is the same record the
    /// shipped app writes; the scenario reads it through the session's temporary data root.
    func lastGeometryRecord() -> String? {
        let path = session.dataDir + "/Logs/Glance.log"
        guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return nil }
        return text.split(separator: "\n")
            .filter { $0.contains("code=settings.geometry") }
            .last.map(String.init)
    }

    /// One `key=value` / `key="quoted value"` field from a diagnostic line.
    func geometryField(_ record: String, _ key: String) -> String? {
        guard let start = record.range(of: "\(key)=") else { return nil }
        var rest = record[start.upperBound...]
        if rest.first == "\"" {
            rest = rest.dropFirst()
            guard let end = rest.firstIndex(of: "\"") else { return nil }
            return String(rest[..<end])
        }
        return String(rest.prefix { $0 != " " })
    }

    /// The quoted `page="<tab> ..."` fields for one page, split on spaces.
    func geometryPageFields(_ record: String, tab: String) -> [String: String] {
        guard let start = record.range(of: "page=\"\(tab) ") else { return [:] }
        let rest = record[start.upperBound...]
        guard let end = rest.firstIndex(of: "\"") else { return [:] }
        var fields: [String: String] = [:]
        for token in rest[..<end].split(separator: " ") {
            let parts = token.split(separator: "=", maxSplits: 1)
            if parts.count == 2 { fields[String(parts[0])] = String(parts[1]) }
        }
        return fields
    }

    func toggleInfo() -> [String: Any] {
        (command("ax-find auto-switch")["result"] as? [String: Any]) ?? [:]
    }

    func toggleValue() -> String? {
        let info = toggleInfo()
        if let value = info["value"] as? String, !value.isEmpty { return value }
        return (info["control_value"] as? NSNumber)?.stringValue
    }

    func clickToggle() -> Bool {
        record(.routedSettingsClick)
        let info = toggleInfo()
        guard let frame = info["frame"] as? [NSNumber], frame.count == 4 else { return false }
        let x = frame[0].doubleValue + frame[2].doubleValue / 2
        let y = frame[1].doubleValue + frame[3].doubleValue / 2
        _ = try? driver.click(CGPoint(x: x, y: y), steps: 4, right: false, clicks: 1)
        return true
    }
}

func scenarioHiddenFlow(_ runner: VSRunner) {
    let expanded = runner.hoverUntilExpanded()
    runner.check("hover_expands_notch", expanded, ["windows": runner.windows().map { $0.object }])

    let (expandedUnroutable, expandedDetail) = runner.unroutable()
    runner.check("expanded_notch_unroutable", expandedUnroutable, expandedDetail)
    let (expandedBelow, expandedBelowDetail) = runner.belowWallpaper()
    runner.check("expanded_notch_below_wallpaper", expandedBelow, expandedBelowDetail)

    // Capture only after the grow spring, expanded frame and published regions have settled;
    // the helper additionally requires two consecutive captures to be byte-identical.
    _ = runner.waitForExpandedRegions(2.0)
    runner.sleep(1.5)
    let notchExpandedDir = URL(fileURLWithPath: runner.session.runDir)
        .appendingPathComponent("capture-hidden/notch-expanded").path
    let notchExpandedCaptures = runner.captureSettledNotch(notchExpandedDir)
    let notchExpandedOk = notchExpandedCaptures.contains {
        (($0["ok"] as? NSNumber)?.boolValue ?? false) &&
        (($0["width"] as? NSNumber)?.intValue ?? 0) >= 1000
    }
    runner.check("hidden_notch_expanded_captured", notchExpandedOk,
                 ["captures": notchExpandedCaptures.count])

    if !runner.settingsQa {
        _ = runner.ensureInactiveForUserOpen()
    }
    let settings = runner.openSettingsViaGear(requireKey: runner.settingsQa)
    runner.check("gear_opens_settings", settings,
                 ["windows": runner.windows().map { $0.object }])

    if settings {
        let (settingsUnroutable, settingsDetail) = runner.unroutable()
        runner.check("settings_unroutable", settingsUnroutable, settingsDetail)
        let (settingsBelow, settingsBelowDetail) = runner.belowWallpaper()
        runner.check("settings_below_wallpaper", settingsBelow, settingsBelowDetail)

        // The Settings window is built in stages; wait until the toggle exists (and in QA mode,
        // until the window is key) before reading or clicking it.
        _ = runner.waitFor(2.0) {
            let info = runner.toggleInfo()
            let frame = info["frame"] as? [NSNumber] ?? []
            let ready = (info["found"] as? NSNumber)?.boolValue == true && frame.count == 4 &&
                frame[2].doubleValue > 0
            if runner.settingsQa {
                return ready && ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
            }
            return ready
        }
        var expectedKeyWindow = 0
        if !runner.settingsQa {
            expectedKeyWindow = runner.verifyNonKeySettingsOpen()
            _ = runner.activateForHiddenRoute()
        }
        let before = runner.toggleValue()
        let beforeConfig = runner.configValue("auto_switch_display") ?? "true"
        let clicked = runner.clickToggle()
        runner.sleep(0.6)
        let after = runner.toggleValue()
        let afterConfig = runner.configValue("auto_switch_display")
        runner.check("toggle_click_persisted", clicked && before != nil && after != before &&
                     afterConfig != nil && afterConfig != beforeConfig,
                     ["before": before ?? "?", "after": after ?? "?", "config_before": beforeConfig,
                      "config_after": afterConfig ?? "?"])
        if !runner.settingsQa {
            let keyedAfterClick = runner.waitFor(2.0) {
                expectedKeyWindow != 0 &&
                ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) == expectedKeyWindow
            }
            let keyState = runner.state()
            runner.check("click_makes_settings_key", keyedAfterClick,
                         ["key_window": keyState["key_window"] ?? 0,
                          "settings_window": expectedKeyWindow,
                          "active": keyState["active"] ?? false])
        }

        // Wait for the final placement; the staged Settings build starts smaller. Accept any
        // designed height (the default grew from 500 to 620 in #92) so this scenario also runs
        // against older builds; #92's own scenario asserts the current default.
        var settled: [NSNumber] = []
        _ = runner.waitFor(2.0) {
            guard let frame = runner.settingsWindowFrame(), frame.count == 4 else { return false }
            let stable = settled.count == 4 && frame == settled
            settled = frame
            return stable && abs(frame[2].doubleValue - 720) < 2
                && frame[3].doubleValue >= 500
        }
        let focusState = runner.state()
        runner.check("sidebar_focus", (focusState["active"] as? Bool) == true &&
                     ((focusState["key_window"] as? NSNumber)?.intValue ?? 0) != 0,
                     ["active": focusState["active"] ?? false,
                      "key": focusState["key_window"] ?? 0])
        runner.markLog()
        let rowInfo = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any]
        var sidebarPoint: CGPoint?
        if let numbers = rowInfo?["frame"] as? [NSNumber], numbers.count == 4,
           numbers[2].doubleValue > 0 {
            sidebarPoint = CGPoint(x: numbers[0].doubleValue + numbers[2].doubleValue / 2,
                                   y: numbers[1].doubleValue + numbers[3].doubleValue / 2)
        } else if let frame = runner.settingsWindowFrame() {
            let top = screenPointSize().height - (frame[1].doubleValue + frame[3].doubleValue)
            sidebarPoint = CGPoint(x: frame[0].doubleValue + 100, y: top + 127)
        }
        let rowFound = (rowInfo?["found"] as? NSNumber)?.boolValue == true
        let beforeHover = (rowInfo?["hovered"] as? NSNumber)?.boolValue ?? false
        if let sidebarPoint { _ = try? runner.driver.move(to: sidebarPoint, steps: 6) }
        runner.sleep(0.25)
        let hoverInfo = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any]
        let hovered = (hoverInfo?["hovered"] as? NSNumber)?.boolValue ?? false
        if let sidebarPoint {
            _ = try? runner.driver.move(to: CGPoint(x: sidebarPoint.x + 300, y: 850), steps: 6)
        }
        runner.sleep(0.25)
        let awayInfo = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any]
        let awayHovered = (awayInfo?["hovered"] as? NSNumber)?.boolValue ?? true
        runner.check("settings_sidebar_row_present", rowFound,
                     ["row": rowInfo ?? [:], "point": sidebarPoint.map { [$0.x, $0.y] } ?? []])
        runner.check("sidebar_hover_changes", rowFound && !beforeHover && hovered && !awayHovered,
                     ["before": beforeHover, "hovered": hovered, "away": awayHovered])
        runner.record(.keyboard)
        _ = try? runner.driver.key(48, flags: [])
        runner.sleep(0.35)
        let first = runner.state()["first_responder"] as? String ?? ""
        runner.check("tab_moves_focus", first == "NSPopUpButton", ["first_responder": first])

        let captureDir = URL(fileURLWithPath: runner.session.runDir)
            .appendingPathComponent("capture-hidden").path
        let capture = (try? runner.driver.capture(captureDir)) ?? [:]
        let captures = capture["captures"] as? [[String: Any]] ?? []
        let settingsWindow = runner.stateWindows().first {
            ($0["class"] as? String) == "GlanceSettingsWindow"
        }.flatMap { ($0["window"] as? NSNumber)?.intValue } ?? 0
        let settingsCandidates = captures.filter {
            (($0["window"] as? NSNumber)?.intValue ?? 0) == settingsWindow
        }
        let settingsCapture = settingsCandidates.first { runner.captureHasContent($0) }
        let metrics = settingsCapture ?? settingsCandidates.first ?? [:]
        runner.check(
            "hidden_settings_captured",
            settingsCapture != nil,
            [
                "captures": captures.count,
                "settings_window": settingsWindow,
                "width": metrics["width"] ?? "?",
                "height": metrics["height"] ?? "?",
                "coverage": metrics["coverage"] ?? "?",
                "luminance": metrics["luminance"] ?? "?",
                "stddev": metrics["stddev"] ?? "?",
            ])

        _ = try? runner.driver.key(53, flags: [])
        let closed = runner.waitFor(2.0) { !runner.settingsOpen(requireKey: false) }
        runner.check("esc_closes_settings", closed, ["windows": runner.windows().map { $0.object }])

        let rehover = runner.hoverUntilExpanded()
        runner.check("hover_works_after_escape", rehover,
                     ["windows": runner.windows().map { $0.object }])
    } else {
        var missing = ["settings_unroutable", "settings_below_wallpaper", "toggle_click_persisted",
                       "settings_sidebar_row_present", "tab_moves_focus", "hidden_settings_captured",
                       "esc_closes_settings", "hover_works_after_escape"]
        if !runner.settingsQa {
            missing.append(contentsOf: ["settings_open_stays_non_key", "click_makes_settings_key"])
        }
        for id in missing {
            runner.check(id, false, ["reason": "settings_not_open"])
        }
    }
    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 4)
    runner.sleep(1.0)
    let notchCollapsedDir = URL(fileURLWithPath: runner.session.runDir)
        .appendingPathComponent("capture-hidden/notch-collapsed").path
    let notchCollapsedCaptures = runner.captureSettledNotch(notchCollapsedDir)
    let notchCollapsedOk = notchCollapsedCaptures.contains {
        (($0["ok"] as? NSNumber)?.boolValue ?? false) &&
        (($0["width"] as? NSNumber)?.intValue ?? 0) >= 1000
    }
    runner.check("hidden_notch_collapsed_captured", notchCollapsedOk,
                 ["captures": notchCollapsedCaptures.count])
}

func scenarioGearRightAfterWake(_ runner: VSRunner) {
    // REG-157 harness guard: hover immediately after launch, then wait only for the grow spring
    // a real user sees. With the hidden-mode occlusion override the spring completes and the
    // gear opens; with `GLANCE_VOCCLUSION=0` the regions stay compact and this fails.
    let expanded = runner.hoverUntilExpanded()
    runner.check("frame_expands", expanded, ["windows": runner.stateWindows()])
    let regionsExpanded = runner.waitForExpandedRegions()
    runner.check("rune_regions_expanded_after_wake", regionsExpanded,
                 ["last_regions": runner.lastRegionsLine()])
    runner.gearClick()
    let settings = runner.waitFor(3.0) { runner.settingsOpen() }
    runner.check("gear_opens_settings_right_after_wake", settings,
                 ["windows": runner.stateWindows()])
}

func scenarioShelfHotkey(_ runner: VSRunner) {
    // Phase B: emulated Carbon Cmd+V into the Shelf through a private pasteboard. The dylib
    // interposes RegisterEventHotKey (never claims the user's chord), records the
    // registration, and delivers kEventHotKeyPressed/Released for a tagged matching key.
    // Reset via pointer-leave; a leaked registration (REG-047 canary) fails.
    let text = "vsession-hotkey-\(Int(Date().timeIntervalSince1970))"
    let pasted = runner.privatePaste(text)
    let privateLength = (pasted["result"] as? [String: Any])?["length"] as? NSNumber
    runner.check("setup_private_pasteboard", privateLength != nil,
                 ["text": text, "reply": pasted])

    let expanded = runner.hoverUntilExpanded()
    runner.check("setup_hover_expands", expanded,
                 ["windows": runner.windows().map { $0.object }])
    let registered = runner.waitFor(2.0) { runner.hotkeyActiveCount() > 0 }
    runner.check("hotkey_registered_when_expanded", registered,
                 ["records": runner.hotkeyRecords()])

    runner.hotkeyPaste()
    let staged = runner.waitFor(3.0) { runner.shelfTextStaged(text) }
    runner.check("shelf_cmd_v_stages_private_item", staged, ["text": text])

    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 8)
    let released = runner.waitFor(2.0) { runner.hotkeyActiveCount() == 0 }
    runner.check("hotkey_released_after_reset", released,
                 ["records": runner.hotkeyRecords()])
    _ = runner.waitFor(1.0) { !runner.expanded() }
}

func scenarioSettingsScroll(_ runner: VSRunner) {
    // Phase B: routed scroll through the real Settings path. The page shell is the observable: a
    // sidebar scroll must not move the page, a page scroll must, and the page must return to the
    // top. At the 720×620 default every page fits (General 559 pt, Memory 448 pt in a 564 pt
    // clip), so the correct positive result is "page shell present, not scrollable"; the REG-076
    // canary keeps its old 500 pt default, still overflows, and must fail page_scroll_moves_page.
    let opened = runner.openSettingsViaGear()
    runner.check("setup_gear_opens_settings", opened,
                 ["windows": runner.windows().map { $0.object }])
    guard opened else {
        for id in ["scroll_page_ready", "page_fits_at_default_size", "sidebar_scroll_keeps_page",
                   "page_scroll_moves_page", "page_scroll_returns_to_top", "settings_still_open"] {
            runner.check(id, false, ["reason": "settings_not_open"])
        }
        return
    }

    // The Settings window is staged. Wait for the final placement and the active page's scroll
    // shell; the fallback row point uses the measured header offset.
    let settings = runner.settingsWindowFrame()
    let top = settings.map { screenPointSize().height - ($0[1].doubleValue + $0[3].doubleValue) } ?? 549
    _ = runner.waitFor(2.0) { runner.settingsPageShell() != nil }
    let shell = runner.settingsPageShell()
    let pageMaxY = (shell?["max_y"] as? NSNumber)?.doubleValue ?? -1
    let pageOffset = (shell?["offset_y"] as? NSNumber)?.doubleValue ?? -1
    runner.check("scroll_page_ready", shell != nil,
                 ["offset": pageOffset, "max_y": pageMaxY,
                  "window": runner.settingsWindowFrame() ?? []])

    guard let shell else {
        runner.scrollSettingsPage(dy: -20, at: CGPoint(x: 250, y: top + 181))
        runner.check("page_fits_at_default_size", false, ["reason": "no page scroll view"])
        runner.check("sidebar_scroll_keeps_page", false, ["reason": "no page scroll view"])
        runner.check("page_scroll_moves_page", false, ["reason": "no page scroll view"])
        runner.check("page_scroll_returns_to_top", false, ["reason": "no page scroll view"])
        runner.check("settings_still_open", runner.settingsOpen(), [:])
        _ = try? runner.driver.key(53, flags: [])
        _ = runner.waitFor(2.0) { !runner.settingsOpen() }
        return
    }

    if pageMaxY <= 0.5 {
        // The page fits the window: there is no scroll range to move. Assert the shell really is
        // complete (the document is no taller than the clip), then prove the wheel is inert.
        let docHeight = (shell["doc_h"] as? NSNumber)?.doubleValue ?? -1
        let clipHeight = (shell["clip_h"] as? NSNumber)?.doubleValue ?? -1
        runner.check("page_fits_at_default_size", docHeight <= clipHeight + 0.5,
                     ["doc_h": docHeight, "clip_h": clipHeight, "max_y": pageMaxY])
        runner.scrollSettingsPage(dy: -20, at: CGPoint(x: 250, y: top + 181))
        runner.sleep(0.35)
        let after = runner.settingsPageShell()
        let afterY = (after?["offset_y"] as? NSNumber)?.doubleValue ?? -1
        runner.check("sidebar_scroll_keeps_page", after != nil && abs(afterY - pageOffset) < 1.0,
                     ["before": pageOffset, "after": afterY])
        runner.check("page_scroll_returns_to_top", after != nil && afterY < 1.0,
                     ["after": afterY])
        runner.check("settings_still_open", runner.settingsOpen(), [:])
        _ = try? runner.driver.key(53, flags: [])
        _ = runner.waitFor(2.0) { !runner.settingsOpen() }
        return
    }

    // Negative: a scroll over the sidebar must not move the page.
    runner.scrollSettingsPage(dy: -20, at: CGPoint(x: 100, y: top + 181))
    runner.sleep(0.35)
    let sidebar = runner.settingsPageScroll()
    runner.check("sidebar_scroll_keeps_page", sidebar != nil && abs(sidebar!.y - pageOffset) < 1.0,
                 ["before": pageOffset, "after": sidebar?.y ?? "?"])

    // Positive: the page scroll bar advances, then returns to the top.
    runner.scrollSettingsPage(dy: -20, at: CGPoint(x: 250, y: top + 181))
    runner.sleep(0.35)
    let down = runner.settingsPageScroll()
    runner.check("page_scroll_moves_page", down != nil && down!.y > pageOffset + 0.5,
                 ["before": pageOffset, "after": down?.y ?? "?"])

    runner.scrollSettingsPage(dy: 20, at: CGPoint(x: 250, y: top + 181))
    runner.sleep(0.35)
    let up = runner.settingsPageScroll()
    runner.check("page_scroll_returns_to_top", up != nil && up!.y < 1.0,
                 ["after": up?.y ?? "?"])

    runner.check("settings_still_open", runner.settingsOpen(), [:])
    _ = try? runner.driver.key(53, flags: [])
    _ = runner.waitFor(2.0) { !runner.settingsOpen() }
}

func scenarioSettingsSize(_ runner: VSRunner) {
    // The default height must show General without scrolling (720×620), and a size the user
    // chose by resizing the window must survive the product's reopen() path.
    let opened = runner.openSettingsViaGear()
    runner.check("setup_gear_opens_settings", opened,
                 ["windows": runner.windows().map { $0.object }])
    guard opened else {
        for id in ["default_size_is_720x620", "general_fits_without_scrolling",
                   "user_resize_applied", "user_size_survives_reopen"] {
            runner.check(id, false, ["reason": "settings_not_open"])
        }
        return
    }

    let defaultOK = runner.waitFor(3.0) {
        guard let frame = runner.settingsWindowFrame(), frame.count == 4 else { return false }
        return abs(frame[2].doubleValue - 720) < 2 && abs(frame[3].doubleValue - 620) < 2
    }
    runner.check("default_size_is_720x620", defaultOK,
                 ["frame": runner.settingsWindowFrame() ?? []])

    // Acceptance for #92, read from the shipped `settings.geometry` record: every General row is
    // inside the document (rows=7/7), the document fits the pane the window's layout intends
    // (`scroll_expected` height), and the only allowed violation is the known copied-scroll-frame
    // defect (#106), which is recorded but ignored here by the ticket instruction.
    let record = runner.lastGeometryRecord() ?? ""
    let page = runner.geometryPageFields(record, tab: "general")
    let contentH = Double(page["content_h"] ?? "") ?? -1
    let rows = page["rows"] ?? "?"
    let expectedScroll = runner.geometryField(record, "scroll_expected") ?? ""
    let expectedClip = Double(expectedScroll.split(separator: "x").last ?? "") ?? -1
    let violations = runner.geometryField(record, "violations") ?? "missing"
    let onlyScrollFrame = !violations.isEmpty &&
        violations.split(separator: ",").allSatisfy {
            $0 == "scroll-frame" || $0.hasSuffix(":scroll-frame")
        }
    let fits = record.contains("active=general")
        && rows == "7/7"
        && contentH > 0
        && expectedClip > 0
        && contentH <= expectedClip + 0.5
        && (violations.isEmpty || onlyScrollFrame)
    runner.check("general_fits_without_scrolling", fits,
                 ["content_h": contentH, "expected_clip_h": expectedClip, "rows": rows,
                  "violations": violations, "record": record])

    // Harness stand-in for the user's resize: the injected dylib sets the live window frame.
    // This is the same native path a drag ends in (windowDidResize + geometry record).
    let resize = runner.command("settings-resize 900 700")["result"] as? [String: Any] ?? [:]
    runner.sleep(0.35)
    let resizedFrame = runner.settingsWindowFrame() ?? []
    let resized = (resize["found"] as? NSNumber)?.boolValue == true
        && resizedFrame.count == 4
        && abs(resizedFrame[2].doubleValue - 900) < 2
        && abs(resizedFrame[3].doubleValue - 700) < 2
    runner.check("user_resize_applied", resized,
                 ["result": resize, "frame": resizedFrame])

    // Reopen the window that already exists: resign the virtual app so hover is allowed again,
    // then gear-click the same Settings entry. open_or_focus takes reopen(); show() must not
    // restore the default size on a non-first show.
    _ = runner.command("resign")
    runner.sleep(0.25)
    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 8)
    _ = runner.waitFor(3.0) { !runner.expanded() }
    let reopened = runner.openSettingsViaGear()
    runner.sleep(0.5)
    let after = runner.settingsWindowFrame() ?? []
    let preserved = reopened && after.count == 4
        && abs(after[2].doubleValue - 900) < 2
        && abs(after[3].doubleValue - 700) < 2
    runner.check("user_size_survives_reopen", preserved,
                 ["reopened": reopened, "frame": after])

    _ = try? runner.driver.key(53, flags: [])
    _ = runner.waitFor(2.0) { !runner.settingsOpen() }
}

func scenarioGearRightAfterWakeNegative(_ runner: VSRunner) {
    // REG-157 negative control: one cold hover, no retries, then the vulnerable ~4 s window.
    // The override-off run must leave the regions compact and the gear dead 3/3.
    runner.notchHover()
    _ = runner.waitFor(2.0) { runner.expanded() }
    Thread.sleep(forTimeInterval: 2.0)
    let line = runner.lastRegionsLine()
    let regionsExpanded = line.contains("regions=[[20.0")
    runner.check("occlusion_override_on_regions_expanded", regionsExpanded,
                 ["last_regions": line])
    runner.gearClick()
    let settings = runner.waitFor(2.5) { runner.settingsOpen() }
    runner.check("occlusion_override_on_gear_opens", settings,
                 ["windows": runner.stateWindows()])
}

func scenarioReg027(_ runner: VSRunner) {
    if !runner.settingsQa {
        _ = runner.ensureInactiveForUserOpen()
    }
    let firstExpand = runner.hoverUntilExpanded()
    runner.check("setup_hover_expands", firstExpand, [:])
    let settings = runner.openSettingsViaGear(requireKey: runner.settingsQa)
    runner.check("setup_gear_opens_settings", settings, [:])
    if settings && !runner.settingsQa {
        let expectedKeyWindow = runner.verifyNonKeySettingsOpen()
        _ = runner.activateForHiddenRoute()
        _ = runner.clickSettingsBodyToKey()
        let keyed = runner.waitFor(2.0) {
            expectedKeyWindow != 0 &&
            ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) == expectedKeyWindow
        }
        runner.check("setup_settings_key", keyed,
                     ["key_window": runner.state()["key_window"] ?? 0,
                      "settings_window": expectedKeyWindow])
        guard keyed else {
            runner.check("hover_opens_with_settings_behind_another_app", false, ["reason": "setup"])
            return
        }
    } else {
        let keyed = runner.waitFor(2.0) {
            let state = runner.state()
            return ((state["key_window"] as? NSNumber)?.intValue ?? 0) != 0
        }
        runner.check("setup_settings_key", keyed, [:])
        guard settings && keyed else {
            runner.check("hover_opens_with_settings_behind_another_app", false, ["reason": "setup"])
            return
        }
    }
    _ = runner.command("resign")
    runner.sleep(0.25)
    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 8)
    let collapsed = runner.waitFor(3.0) { !runner.expanded() }
    runner.check("setup_notch_collapsed_after_resign", collapsed, [:])
    runner.notchHover()
    let reopened = runner.waitFor(1.5) { runner.expanded() }
    runner.check("hover_opens_with_settings_behind_another_app", reopened,
                 ["windows": runner.windows().map { $0.object }])
    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 4)
}

func scenarioReg076(_ runner: VSRunner) {
    if !runner.settingsQa {
        _ = runner.ensureInactiveForUserOpen()
    }
    let settingsOk = runner.openSettingsViaGear(requireKey: runner.settingsQa)
    runner.check("setup_gear_opens_settings", settingsOk, [:])
    let settings = settingsOk
    runner.check("setup_settings_open", settings, [:])
    guard settings else {
        runner.check("routed_click_changes_toggle", false, ["reason": "setup"])
        return
    }
    var expectedKeyWindow = 0
    if !runner.settingsQa {
        _ = runner.waitFor(2.0) {
            let info = runner.toggleInfo()
            let frame = info["frame"] as? [NSNumber] ?? []
            return (info["found"] as? NSNumber)?.boolValue == true && frame.count == 4 &&
                frame[2].doubleValue > 0
        }
        expectedKeyWindow = runner.verifyNonKeySettingsOpen()
        _ = runner.activateForHiddenRoute()
    }
    runner.sleep(0.4)
    let before = runner.toggleValue()
    let clicked = runner.clickToggle()
    runner.sleep(0.8)
    let after = runner.toggleValue()
    runner.check("routed_click_changes_toggle", clicked && before != nil && after != before,
                 ["before": before ?? "?", "after": after ?? "?"])
    if !runner.settingsQa {
        let keyedAfterClick = runner.waitFor(2.0) {
            expectedKeyWindow != 0 &&
            ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) == expectedKeyWindow
        }
        let keyState = runner.state()
        runner.check("click_makes_settings_key", keyedAfterClick,
                     ["key_window": keyState["key_window"] ?? 0,
                      "settings_window": expectedKeyWindow,
                      "active": keyState["active"] ?? false])
    }
}

func scenarioMenuSettings(_ runner: VSRunner) {
    let settings = runner.openSettingsViaStatusMenu()
    runner.check("status_menu_opens_settings", settings, [:])
    runner.check("menu_opens_settings", settings, ["windows": runner.windows().map { $0.object }])
    if settings {
        _ = runner.waitFor(2.5) {
            ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
        }
        let state = runner.state()
        let key = (state["key_window"] as? NSNumber)?.intValue ?? 0
        runner.check("menu_settings_is_key", key != 0,
                     ["key_window": key, "active": state["active"] ?? false])
        runner.markLog()
        _ = try? runner.driver.key(53, flags: [])
        let closed = runner.waitFor(2.0) { !runner.settingsOpen(requireKey: false) }
        runner.check("menu_settings_esc_closes", closed, [:])
    } else {
        runner.check("menu_settings_is_key", false, ["reason": "not_open"])
        runner.check("menu_settings_esc_closes", false, ["reason": "not_open"])
    }
}

// REG-195: see docs/regressions.md
func scenarioSettingsCloseFocus(_ runner: VSRunner) {
    let settings = runner.openSettingsViaGear()
    runner.check("setup_gear_opens_settings", settings, [:])
    guard settings else { return }
    // Let the staged open finish (window built, key transferred) before scoping the close.
    _ = runner.waitFor(2.0) {
        ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
    }
    runner.sleep(0.4)
    // The shipped contract: Settings never takes app activation, and a user switching away is
    // not a Glance state. Closing must therefore request no activation of any app.
    let closeOffset = runner.logNext()
    _ = try? runner.driver.key(53, flags: [])
    let closed = runner.waitFor(2.0) { !runner.settingsOpen(requireKey: false) }
    runner.check("settings_esc_closes", closed, [:])
    runner.sleep(0.25)
    let requests = runner.events(after: closeOffset).filter {
        let event = $0["event"] as? String ?? ""
        return event == "activate_called" || event == "yield_activation" ||
               event == "model_activate_other"
    }
    runner.check("close_requests_no_activation", requests.isEmpty, ["requests": requests])
}

// REG-T155-1: see docs/regressions.md
// REG-T155-2: see docs/regressions.md
func scenarioRegT155(_ runner: VSRunner) {
    // The shipped contract: another app owns the keyboard. The hidden session's virtual focus
    // starts inactive; resign explicitly so a leaked prior scenario cannot make this vacuous.
    _ = runner.command("resign")
    runner.check("setup_app_inactive", runner.waitFor(1.0) {
        (runner.state()["active"] as? Bool) == false
    }, ["active": runner.state()["active"] ?? "?"])

    // Open the way a real user does: hover the notch and click the gear. The open is a user
    // open (no background/activation debug mode), so the product must not take the keyboard.
    let opened = runner.openSettingsViaGear(requireKey: false)
    let state = runner.state()
    let active = state["active"] as? Bool ?? true
    let key = (state["key_window"] as? NSNumber)?.intValue ?? 0
    let settingsWindow = (runner.settingsWindowEntry()?["window"] as? NSNumber)?.intValue ?? 0
    runner.check("settings_opens_while_inactive", opened && !active,
                 ["opened": opened, "active": active, "key_window": key])
    runner.check("settings_not_key_while_inactive",
                 opened && !active && settingsWindow != 0 && key != settingsWindow,
                 ["key_window": key, "settings_window": settingsWindow, "active": active])
    // No Glance window may own the keyboard while another app is active: the notch released its
    // keys when Settings opened, and Settings stayed non-key.
    let no_key_window = runner.waitFor(1.0) {
        ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) == 0
    }
    runner.check("no_glance_key_window_while_inactive", opened && no_key_window,
                 ["key_window": runner.state()["key_window"] ?? 0,
                  "settings_window": settingsWindow])

    // A keystroke while the user's app owns the keyboard must not be consumed by Glance.
    let keyOffset = runner.logNext()
    runner.record(.keyboard)
    _ = try? runner.driver.key(0, flags: [])
    runner.sleep(0.25)
    let keyEvents = runner.events(after: keyOffset)
    let dropped = keyEvents.contains {
        ($0["event"] as? String) == "key_dropped" &&
        (($0["reason"] as? String) == "no_key_window")
    }
    runner.check("inactive_keystroke_not_consumed", dropped,
                 ["events": keyEvents.map { $0["event"] ?? "?" }])

    // The hidden route model compares window levels and cannot tell an equal-level window that
    // was ordered in front from the user's window. With the shipped normal-level open the routed
    // click would be attributed to the user's app. Activate the test app after the non-key open
    // so the routed click reaches the panel; the shipped inactive ordering is covered by
    // gate-settings' direct click and by the visible order script.
    _ = runner.command("activate")
    runner.record(.activationRequest)
    let activatedBeforeClick = runner.waitFor(1.0) {
        (runner.state()["active"] as? Bool) == true
    }
    runner.check("setup_active_for_hidden_route", activatedBeforeClick,
                 ["active": runner.state()["active"] ?? "?"])

    // The first click must be delivered to a sidebar row and change the page BEFORE any key
    // transition starts (#84, #155). The page-first order is asserted from the product log:
    // `settings.sidebar_select ... key=false` must precede `settings.key stage=handover`.
    let rowInfo = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any]
    var rowPoint: CGPoint?
    if let numbers = rowInfo?["frame"] as? [NSNumber], numbers.count == 4,
       numbers[2].doubleValue > 0 {
        // The first row's frame; row 1 is one 30 pt row below its centre.
        rowPoint = CGPoint(x: numbers[0].doubleValue + numbers[2].doubleValue / 2,
                           y: numbers[1].doubleValue + numbers[3].doubleValue * 1.5)
    } else if let frame = runner.settingsWindowFrame() {
        let top = screenPointSize().height - (frame[1].doubleValue + frame[3].doubleValue)
        rowPoint = CGPoint(x: frame[0].doubleValue + 100, y: top + 157)
    }
    let logPath = runner.session.dataDir + "/Logs/Glance.log"
    let logMark = ((try? String(contentsOfFile: logPath, encoding: .utf8)) ?? "")
        .split(separator: "\n").count
    var clicked = false
    if let rowPoint {
        runner.record(.routedSettingsClick)
        _ = try? runner.driver.click(rowPoint, steps: 6, right: false, clicks: 1)
        clicked = true
    }
    runner.sleep(1.2)
    let logLines = ((try? String(contentsOfFile: logPath, encoding: .utf8)) ?? "")
        .split(separator: "\n").map(String.init)
    let afterClick = Array(logLines.dropFirst(logMark))
    let selectIndex = afterClick.lastIndex {
        $0.contains("code=settings.sidebar_select") && $0.contains("row=1")
    }
    let commitIndex = afterClick.firstIndex {
        $0.contains("code=settings.key") && $0.contains("stage=commit")
    }
    let handoverIndex = afterClick.firstIndex {
        $0.contains("code=settings.key") && $0.contains("stage=handover")
    }
    let pageFirst = selectIndex != nil && commitIndex != nil && handoverIndex != nil
        && selectIndex! < commitIndex!
        && commitIndex! < handoverIndex!
        && afterClick[selectIndex!].contains("key=false")
    runner.check("first_click_changes_page_before_key",
                 clicked && pageFirst,
                 ["log": Array(afterClick.suffix(12))])
    let afterState = runner.state()
    let afterActive = afterState["active"] as? Bool ?? true
    let afterKey = (afterState["key_window"] as? NSNumber)?.intValue ?? 0
    // The hidden setup activated the test app so the routed click could reach the normal-level
    // panel; what matters here is that the click did not change activation.
    runner.check("first_click_does_not_change_activation",
                 activatedBeforeClick && afterActive,
                 ["active_before": activatedBeforeClick, "active_after": afterActive])
    runner.check("first_click_may_key_settings",
                 settingsWindow != 0 && afterKey == settingsWindow,
                 ["key_window": afterKey, "settings_window": settingsWindow])

    // After the handover the keyboard is Settings': Tab moves to a control, Esc closes.
    runner.record(.keyboard)
    _ = try? runner.driver.key(48, flags: [])
    runner.sleep(0.35)
    let first = runner.state()["first_responder"] as? String ?? ""
    let tab_moved = !first.isEmpty && first != "-" && first != "GlanceSettingsSidebarTable"
    runner.check("tab_after_handover_moves_focus", tab_moved,
                 ["first_responder": first])

    // Close must request no activation (REG-195).
    let closeOffset = runner.logNext()
    _ = try? runner.driver.key(53, flags: [])
    let closed = runner.waitFor(2.0) { !runner.settingsOpen(requireKey: false) }
    runner.sleep(0.25)
    let closeEvents = runner.events(after: closeOffset)
    let activations = closeEvents.filter {
        let event = $0["event"] as? String ?? ""
        return event == "activate_called" || event == "yield_activation" ||
               event == "model_activate_other"
    }
    runner.check("page_first_esc_closes", closed, [:])
    runner.check("close_requests_no_activation", closed && activations.isEmpty,
                 ["closed": closed, "requests": activations])

    // Active half: Glance is already the user's app, so the panel keeps the delivered key-on-open
    // behaviour. The hidden session models activation without touching the user's front app.
    _ = runner.command("activate")
    runner.record(.activationRequest)
    let activeAgain = runner.waitFor(1.0) { (runner.state()["active"] as? Bool) == true }
    runner.check("setup_app_active", activeAgain, ["active": runner.state()["active"] ?? "?"])
    let reopened = runner.openSettingsViaGear()
    let finalState = runner.state()
    let finalActive = finalState["active"] as? Bool ?? false
    let finalKey = (finalState["key_window"] as? NSNumber)?.intValue ?? 0
    runner.check("settings_key_when_glance_active",
                 reopened && finalActive && finalKey != 0,
                 ["opened": reopened, "active": finalActive, "key_window": finalKey])
    _ = try? runner.driver.key(53, flags: [])
    _ = runner.waitFor(2.0) { !runner.settingsOpen(requireKey: false) }
}

func scenarioActivation(_ runner: VSRunner) {
    let expanded = runner.hoverUntilExpanded()
    runner.check("setup_hover_expands", expanded, [:])
    // The activation target itself is key acquisition; the setup only proves the real gear
    // opened the window (instance/geometry), so the canary can reach the key assertion.
    let settings = runner.openSettingsViaGear(requireKey: false)
    runner.check("setup_gear_opens_settings", settings, [:])
    // Activation is scheduled after menu tracking ends (or the 300 ms fallback). Give the
    // product's activation path its full window before judging it.
    _ = runner.waitFor(2.5) {
        ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
    }
    runner.record(.activationRequest)
    let state = runner.state()
    let active = (state["active"] as? Bool) ?? false
    let key = (state["key_window"] as? NSNumber)?.intValue ?? 0
    runner.check("settings_activation_grants_active", active,
                 ["active": active, "key_window": key, "policy": state["other_front"] ?? "?"])
    runner.check("settings_becomes_key", key != 0, ["key_window": key])
}



func scenarioCursorAuthority(_ runner: VSRunner) {
    // Reproduce AppKit coalescing: the driver publishes the final cursor state, then an older
    // mouseMoved is dequeued. mouseLocation/pressedMouseButtons must use the driver snapshot.
    let height = screenPointSize().height
    let finalTopLeft = CGPoint(x: 900, y: 8)
    runner.driver.setStateForTest(finalTopLeft, buttons: 1)
    _ = try? runner.driver.nudgeWithoutStateForTest(CGPoint(x: 900, y: 156))
    runner.sleep(0.25)
    let state = runner.state()
    let cursor = NSPointFromString(state["cursor"] as? String ?? "?")
    let buttons = (state["buttons"] as? NSNumber)?.uintValue ?? 0
    runner.check("coalesced_cursor_authority",
                 abs(cursor.x - 900) < 0.5 && abs(cursor.y - (height - 8)) < 0.5 && buttons == 1,
                 ["state_cursor": state["cursor"] ?? "?", "buttons": buttons,
                  "expected_cursor": [900, height - 8], "posted_event": [900, 156]])
}

func scenarioPreflight(_ runner: VSRunner) {
    let result = runner.command("preflight")
    let inner = result["result"] as? [String: Any] ?? [:]
    let ok = (inner["ok"] as? Bool) ?? false
    runner.check("preflight_ok", ok, ["checks": inner["checks"] ?? []])
    let hidden = inner["hidden"] as? [String: Any] ?? [:]
    runner.check("preflight_hidden", (hidden["enabled"] as? Bool) ?? false, hidden)
}

func scenarioNamed(_ name: String, _ runner: VSRunner) -> Bool {
    switch name {
    case "hidden-flow": scenarioHiddenFlow(runner)
    case "gear-click-right-after-wake": scenarioGearRightAfterWake(runner)
    case "gear-click-right-after-wake-negative": scenarioGearRightAfterWakeNegative(runner)
    case "reg027": scenarioReg027(runner)
    case "reg076": scenarioReg076(runner)
    case "menu-settings": scenarioMenuSettings(runner)
    case "settings-close-focus": scenarioSettingsCloseFocus(runner)
    case "settings-scroll": scenarioSettingsScroll(runner)
    case "settings-size": scenarioSettingsSize(runner)
    case "reg-t155": scenarioRegT155(runner)
    case "shelf-hotkey": scenarioShelfHotkey(runner)
    case "activation": scenarioActivation(runner)
    case "preflight": scenarioPreflight(runner)
    case "cursor-authority": scenarioCursorAuthority(runner)
    default: return false
    }
    runner.finishSafetyChecks()
    return true
}
