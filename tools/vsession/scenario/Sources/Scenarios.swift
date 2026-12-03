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
}

let scenarioSetupDirect: [String: [String]] = [:]

let scenarioPaths: [String: Set<ScenarioPath>] = [
    "hidden-flow": [.notchHover, .notchGearClick, .routedSettingsClick, .keyboard],
    "reg027": [.notchHover, .notchGearClick],
    "gear-click-right-after-wake": [.notchHover, .notchGearClick],
    "reg076": [.notchHover, .notchGearClick, .routedSettingsClick],
    "menu-settings": [.statusItemPress, .routedMenuItemClick],
    "activation": [.notchHover, .notchGearClick, .activationRequest],
    "preflight": [],
]

final class VSRunner {
    let session: VSSession
    let driver: VSDriver
    var checks: [VSCheck] = []
    var logOffset: UInt64 = 0
    var paths: Set<ScenarioPath> = []

    func record(_ path: ScenarioPath) { paths.insert(path) }

    init(session: VSSession) {
        self.session = session
        self.driver = VSDriver(session: session)
        logOffset = ((try? FileManager.default.attributesOfItem(atPath: session.logPath))?[.size] as? NSNumber)?.uint64Value ?? 0
    }

    func check(_ id: String, _ ok: Bool, _ detail: [String: Any] = [:]) {
        checks.append(VSCheck(id: id, ok: ok, detail: detail))
        print("\(ok ? "PASS" : "FAIL") \(id) \(jsonString(detail))")
    }

    func sleep(_ seconds: Double) { Thread.sleep(forTimeInterval: seconds) }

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

    func settingsOpen() -> Bool {
        stateWindows().contains { ($0["class"] as? String) == "GlanceSettingsWindow" }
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
                    if let route = driver.route(point), route.pid == session.pid {
                        leaks.append(["window": windowNumber, "x": point.x, "y": point.y])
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

    func openSettingsViaGear() -> Bool {
        if !expanded() {
            notchHover()
            guard waitFor(2.0, { self.expanded() }) else { return false }
        }
        guard waitForExpandedRegions() else { return false }
        gearClick()
        return waitFor(3.0) { self.settingsOpen() }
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

    func openSettingsViaStatusMenu() -> Bool {
        // Real user path: activate the menu-bar app (setup), AX-press its own system-hosted
        // menu extra, then inject a routed click on the Settings… item. No direct menu action.
        _ = command("activate")
        let pressed = axPressExtras(session.pid)
        let bar = axExtrasMenuBar(session.pid)
        let frameReady = waitFor(1.5, { self.statusMenuSettingsFrame() != nil })
        check("setup_status_menu_opened", frameReady,
              ["ax_result": pressed["result"] ?? "?", "bar_children": bar.map { axChildren($0).count } ?? -1])
        guard frameReady, let frame = statusMenuSettingsFrame() else { return false }
        record(.statusItemPress)
        record(.routedMenuItemClick)
        _ = try? driver.click(CGPoint(x: frame.midX, y: frame.midY), steps: 1,
                              right: false, clicks: 1)
        return waitFor(3.0) { self.settingsOpen() }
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

    let settings = runner.openSettingsViaGear()
    runner.check("gear_opens_settings", settings,
                 ["windows": runner.windows().map { $0.object }])

    if settings {
        let (settingsUnroutable, settingsDetail) = runner.unroutable()
        runner.check("settings_unroutable", settingsUnroutable, settingsDetail)
        let (settingsBelow, settingsBelowDetail) = runner.belowWallpaper()
        runner.check("settings_below_wallpaper", settingsBelow, settingsBelowDetail)

        // The Settings window is built in stages; wait until the toggle exists and the window is
        // key before reading or clicking it.
        _ = runner.waitFor(2.0) {
            let info = runner.toggleInfo()
            let frame = info["frame"] as? [NSNumber] ?? []
            return (info["found"] as? NSNumber)?.boolValue == true && frame.count == 4 &&
                   frame[2].doubleValue > 0 &&
                   ((runner.state()["key_window"] as? NSNumber)?.intValue ?? 0) != 0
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

        // Wait for the final 720x500 placement; the staged Settings build starts smaller.
        _ = runner.waitFor(2.0) {
            let frame = runner.settingsWindowFrame()
            return frame != nil && abs(frame![2].doubleValue - 720) < 2 &&
                   abs(frame![3].doubleValue - 500) < 2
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
        if let sidebarPoint { _ = try? runner.driver.move(to: sidebarPoint, steps: 6) }
        runner.sleep(0.25)
        let rowFound = (rowInfo?["found"] as? NSNumber)?.boolValue == true
        runner.check("settings_sidebar_row_present", rowFound,
                     ["row": rowInfo ?? [:], "point": sidebarPoint.map { [$0.x, $0.y] } ?? []])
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
        let settingsCapture = captures.first {
            (($0["window"] as? NSNumber)?.intValue ?? 0) == settingsWindow &&
            (($0["ok"] as? NSNumber)?.boolValue ?? false) &&
            (($0["coverage"] as? NSNumber)?.doubleValue ?? 0) >= 0.99
        }
        runner.check("hidden_settings_captured", settingsCapture != nil,
                     ["captures": captures.count, "settings_window": settingsWindow])

        _ = try? runner.driver.key(53, flags: [])
        let closed = runner.waitFor(2.0) { !runner.settingsOpen() }
        runner.check("esc_closes_settings", closed, ["windows": runner.windows().map { $0.object }])

        let rehover = runner.hoverUntilExpanded()
        runner.check("hover_works_after_escape", rehover,
                     ["windows": runner.windows().map { $0.object }])
    } else {
        for id in ["settings_unroutable", "settings_below_wallpaper", "toggle_click_persisted",
                   "settings_sidebar_row_present", "tab_moves_focus", "hidden_settings_captured",
                   "esc_closes_settings", "hover_works_after_escape"] {
            runner.check(id, false, ["reason": "settings_not_open"])
        }
    }
    _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 4)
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

func scenarioReg027(_ runner: VSRunner) {
    let firstExpand = runner.hoverUntilExpanded()
    runner.check("setup_hover_expands", firstExpand, [:])
    let settings = runner.openSettingsViaGear()
    runner.check("setup_gear_opens_settings", settings, [:])
    let keyed = runner.waitFor(2.0) {
        let state = runner.state()
        return ((state["key_window"] as? NSNumber)?.intValue ?? 0) != 0
    }
    runner.check("setup_settings_key", keyed, [:])
    guard settings && keyed else {
        runner.check("hover_opens_with_settings_behind_another_app", false, ["reason": "setup"])
        return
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
    let settingsOk = runner.openSettingsViaGear()
    runner.check("setup_gear_opens_settings", settingsOk, [:])
    let settings = settingsOk
    runner.check("setup_settings_open", settings, [:])
    guard settings else {
        runner.check("routed_click_changes_toggle", false, ["reason": "setup"])
        return
    }
    runner.sleep(0.4)
    let before = runner.toggleValue()
    let clicked = runner.clickToggle()
    runner.sleep(0.8)
    let after = runner.toggleValue()
    runner.check("routed_click_changes_toggle", clicked && before != nil && after != before,
                 ["before": before ?? "?", "after": after ?? "?"])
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
        let closed = runner.waitFor(2.0) { !runner.settingsOpen() }
        runner.check("menu_settings_esc_closes", closed, [:])
    } else {
        runner.check("menu_settings_is_key", false, ["reason": "not_open"])
        runner.check("menu_settings_esc_closes", false, ["reason": "not_open"])
    }
}

func scenarioActivation(_ runner: VSRunner) {
    let expanded = runner.hoverUntilExpanded()
    runner.check("setup_hover_expands", expanded, [:])
    let settings = runner.openSettingsViaGear()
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
    case "reg027": scenarioReg027(runner)
    case "reg076": scenarioReg076(runner)
    case "menu-settings": scenarioMenuSettings(runner)
    case "activation": scenarioActivation(runner)
    case "preflight": scenarioPreflight(runner)
    default: return false
    }
    return true
}
