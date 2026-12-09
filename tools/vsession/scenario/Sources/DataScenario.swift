import Foundation
import AppKit
import CoreGraphics

// #167: declarative Settings scenarios as data. This interpreter decodes the
// exact JSON schema validated in Rust (`crates/glance-gate/src/data_scenario.rs`):
// every field is named explicitly below, `kind` discriminators are the same
// kebab-case strings, and `dataScenarioRejectUnknownKeys` applies the same
// per-kind key table the Rust decoder enforces (Swift's synthesized Decodable
// would otherwise silently ignore unknown or irrelevant fields).
//
// Only APIs that already exist in this tree are used: VSRunner methods from
// Scenarios.swift, the driver from VSDriver.swift, and the #175 helpers
// `ensureInactiveForUserOpen`, `verifyNonKeySettingsOpen`,
// `activateForHiddenRoute` and `clickSettingsBodyToKey`. No method is invented
// here; anything this file cannot express through those would throw `fail(...)`
// instead of weakening a check. The #168 Notch kinds reuse the shipped
// mechanisms exactly: parking is the `driver.move` to (900, 600) every shipped
// scenario uses to reset the notch, the settled notch capture is
// `captureSettledNotch` judged by the hidden-flow width rule, the hotkey and
// shelf steps are `privatePaste`/`hotkeyPaste`/`shelfTextStaged`, the
// occlusion predicate reads the `occlusion_override` harness event, and the
// compact-time predicate reads the app-side probe's `COMPACT_TIME_PROBE
// result ... ok=true` line from app.log (the same file `lastRegionsLine`
// reads).
//
// main.swift wires `--data-scenario <path>` (#167): it pre-parses the spec
// with `loadDataScenarioSpec`, refuses CLI flags that contradict it, starts
// the session with the spec's exact `settingsQa`/`activationDebug`, then
// calls `runDataScenario`. This file is uncompiled on Linux; the Mac compile
// and run remain required.

struct DataScenarioSpec: Decodable {
    let name: String
    let description: String
    let settingsQa: Bool
    let activationDebug: String?
    let testsTimeItself: Bool
    let requiredPaths: [String]
    let steps: [DataStep]
    // Launch contract (#168 compact-time), identical to the Rust
    // `app_args`/`env` fields: args pass to the app verbatim, env is
    // applied through startSession's filter, and "{tmp}" in a value
    // expands to a fresh per-run temp root prepared in main.swift.
    // Absent in every spec that does not declare a launch contract.
    let appArgs: [String]?
    let env: [String: String]?
    // Session config.toml entries (`key = value` lines written verbatim
    // by startSession into the isolated data root; string values carry
    // their TOML quotes). Only compact-time declares one.
    let config: [String: String]?

    enum CodingKeys: String, CodingKey {
        case name
        case description
        case settingsQa = "settings_qa"
        case activationDebug = "activation_debug"
        case testsTimeItself = "tests_time_itself"
        case requiredPaths = "required_paths"
        case steps
        case appArgs = "app_args"
        case env
        case config
    }
}

struct DataStep: Decodable {
    let kind: String
    let row: Int?
    let code: Int?
    let flags: [String]?
    let dy: Int?
    let width: Int?
    let height: Int?
    let checkId: String?
    let predicate: DataPredicate?
    let timeoutMs: Int?
    let ms: Int?
    let reason: String?
    let x: Int?
    let y: Int?
    let text: String?
    let label: String?
    let expected: Bool?

    enum CodingKeys: String, CodingKey {
        case kind
        case row
        case code
        case flags
        case dy
        case width
        case height
        case checkId = "check_id"
        case predicate
        case timeoutMs = "timeout_ms"
        case ms
        case reason
        case x
        case y
        case text
        case label
        case expected
    }
}

struct DataPredicate: Decodable {
    let kind: String
    let requireKey: Bool?
    let className: String?
    let width: Int?
    let height: Int?
    let tolerance: Int?
    let text: String?

    enum CodingKeys: String, CodingKey {
        case kind
        case requireKey = "require_key"
        case className = "class"
        case width
        case height
        case tolerance
        case text
    }
}

// The per-kind allowed-field table, mirroring the Rust decoder exactly: a unit
// kind takes no field beyond `kind`, and a field belonging to another kind is
// rejected rather than ignored.
let dataStepFields: [String: Set<String>] = [
    "resign": [],
    "activate": [],
    "hover-notch": [],
    "park-pointer": [],
    "hover-edge": ["x", "y"],
    "private-paste": ["text"],
    "hotkey-paste": [],
    "capture-notch": ["label"],
    "check-hotkey-active": ["expected", "check_id"],
    "click-gear": [],
    "open-status-menu": [],
    "click-toggle": [],
    "click-sidebar-row": ["row"],
    "click-settings-body": [],
    "hover-sidebar-row": [],
    "key": ["code", "flags"],
    "scroll-settings": ["dy"],
    "resize-settings": ["width", "height"],
    "close-settings": [],
    "capture-settings": [],
    "check-unroutable": ["check_id"],
    "check-below-wallpaper": ["check_id"],
    "wait-for": ["predicate", "timeout_ms", "check_id"],
    "timed-wait": ["ms", "reason"],
    "assert": ["check_id", "predicate"],
]

let dataPredicateFields: [String: Set<String>] = [
    "app-inactive": [],
    "app-active": [],
    "notch-expanded": [],
    "notch-collapsed": [],
    "expanded-regions-ready": [],
    "settings-open": ["require_key"],
    "settings-closed": [],
    "settings-non-key": [],
    "settings-key": [],
    "toggle-changed": [],
    "sidebar-hover-changed": [],
    "first-responder-is": ["class"],
    "first-responder-moved": [],
    "page-scroll-moved": [],
    "page-scroll-unchanged": [],
    "page-at-top": [],
    "settings-size-matches": ["width", "height", "tolerance"],
    "no-activation-requests": [],
    "capture-has-content": [],
    "unroutable": [],
    "below-wallpaper": [],
    "inactive-keystroke-dropped": [],
    "first-click-page-before-key": [],
    "hotkey-registered": [],
    "hotkey-released": [],
    "shelf-text-staged": ["text"],
    "notch-capture-has-content": [],
    "compact-time-row-present": [],
    "occlusion-override-applied": [],
]

func dataScenarioRejectUnknownKeys(_ data: Data) throws {
    guard let raw = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        throw fail("data scenario is not a JSON object")
    }
    let topAllowed: Set<String> = [
        "name", "description", "settings_qa", "activation_debug",
        "tests_time_itself", "required_paths", "steps", "app_args", "env", "config",
    ]
    for key in raw.keys where !topAllowed.contains(key) {
        throw fail("data scenario has unknown field \(key)")
    }
    guard let steps = raw["steps"] as? [[String: Any]] else {
        throw fail("data scenario steps must be an array of objects")
    }
    for step in steps {
        guard let kind = step["kind"] as? String, let fields = dataStepFields[kind] else {
            throw fail("data scenario has unknown step kind \(step["kind"] ?? "?")")
        }
        let allowed = fields.union(["kind"])
        for key in step.keys where !allowed.contains(key) {
            throw fail("data scenario step \(kind) has unknown field \(key)")
        }
        if let predicate = step["predicate"] as? [String: Any] {
            guard let predicateKind = predicate["kind"] as? String,
                  let predicateFields = dataPredicateFields[predicateKind] else {
                throw fail("data scenario step \(kind) has unknown predicate kind \(predicate["kind"] ?? "?")")
            }
            let predicateAllowed = predicateFields.union(["kind"])
            for key in predicate.keys where !predicateAllowed.contains(key) {
                throw fail("data scenario predicate \(predicateKind) has unknown field \(key)")
            }
        }
    }
}

final class DataScenarioInterpreter {
    let spec: DataScenarioSpec
    let runner: VSRunner
    var toggleBefore: String?
    var sidebarHoverBefore: Bool?
    var firstResponderBefore: String?
    var pageOffsetBefore: Double?
    var closeLogOffset: UInt64
    var keyLogOffset: UInt64 = 0
    var firstClickLogLineCount: Int = 0
    var firstClickRow: Int = 1
    var captureHasContentNow: Bool = false
    var notchCaptureHasContentNow: Bool = false

    init(spec: DataScenarioSpec, runner: VSRunner) {
        self.spec = spec
        self.runner = runner
        self.closeLogOffset = runner.logNext()
    }

    func evaluate(_ predicate: DataPredicate) -> Bool {
        switch predicate.kind {
        case "app-inactive":
            return (runner.state()["active"] as? Bool) == false
        case "app-active":
            return (runner.state()["active"] as? Bool) == true
        case "notch-expanded":
            return runner.expanded()
        case "notch-collapsed":
            return !runner.expanded()
        case "expanded-regions-ready":
            return runner.lastRegionsLine().contains("regions=[[20.0")
        case "settings-open":
            guard let requireKey = predicate.requireKey else { return false }
            return runner.settingsOpen(requireKey: requireKey)
        case "settings-closed":
            return !runner.settingsOpen(requireKey: false)
        case "settings-non-key":
            let keyWindow = (runner.state()["key_window"] as? NSNumber)?.intValue ?? 0
            let settingsWindow = (runner.settingsWindowEntry()?["window"] as? NSNumber)?.intValue ?? 0
            return runner.settingsOpen(requireKey: false)
                && settingsWindow != 0 && keyWindow != settingsWindow
        case "settings-key":
            return runner.settingsOpen(requireKey: true)
        case "toggle-changed":
            guard let before = toggleBefore, let after = runner.toggleValue() else { return false }
            return after != before
        case "sidebar-hover-changed":
            guard let before = sidebarHoverBefore else { return false }
            let info = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any] ?? [:]
            let hovered = (info["hovered"] as? NSNumber)?.boolValue ?? false
            return hovered != before
        case "first-responder-is":
            guard let className = predicate.className else { return false }
            return (runner.state()["first_responder"] as? String ?? "") == className
        case "first-responder-moved":
            guard let before = firstResponderBefore else { return false }
            let now = runner.state()["first_responder"] as? String ?? ""
            return now != before && !now.isEmpty && now != "-"
        case "page-scroll-moved":
            guard let before = pageOffsetBefore, let page = dataPageScroll() else {
                return false
            }
            return abs(page.y - before) > 0.5
        case "page-scroll-unchanged":
            guard let before = pageOffsetBefore, let page = dataPageScroll() else {
                return false
            }
            return abs(page.y - before) < 1.0
        case "page-at-top":
            guard let shell = dataPageShell(),
                  let offsetY = (shell["offset_y"] as? NSNumber)?.doubleValue else { return false }
            return offsetY < 1.0
        case "settings-size-matches":
            guard let width = predicate.width, let height = predicate.height,
                  let tolerance = predicate.tolerance,
                  let frame = runner.settingsWindowFrame(), frame.count == 4 else { return false }
            return abs(frame[2].doubleValue - Double(width)) <= Double(tolerance)
                && abs(frame[3].doubleValue - Double(height)) <= Double(tolerance)
        case "no-activation-requests":
            let requests = runner.events(after: closeLogOffset).filter { event in
                let name = event["event"] as? String ?? ""
                return name == "activate_called" || name == "yield_activation"
                    || name == "model_activate_other"
            }
            return requests.isEmpty
        case "capture-has-content":
            return captureHasContentNow
        case "unroutable":
            return runner.unroutable().0
        case "below-wallpaper":
            return runner.belowWallpaper().0
        case "inactive-keystroke-dropped":
            return runner.events(after: keyLogOffset).contains {
                ($0["event"] as? String) == "key_dropped"
                    && ($0["reason"] as? String) == "no_key_window"
            }
        case "first-click-page-before-key":
            return firstClickPageBeforeKey()
        case "hotkey-registered":
            return runner.hotkeyActiveCount() > 0
        case "hotkey-released":
            return runner.hotkeyActiveCount() == 0
        case "shelf-text-staged":
            guard let text = predicate.text else { return false }
            return runner.shelfTextStaged(text)
        case "notch-capture-has-content":
            return notchCaptureHasContentNow
        case "compact-time-row-present":
            return compactTimeRowPresent()
        case "occlusion-override-applied":
            return runner.events(after: 0).contains {
                ($0["event"] as? String) == "occlusion_override"
                    && (($0["enabled"] as? NSNumber)?.boolValue ?? false)
            }
        default:
            return false
        }
    }

    /// The Settings page shell from `scroll-state`, selected by
    /// WINDOW-LOCAL x. `VSRunner.settingsPageShell()` filters by screen
    /// x > 240, which only separates sidebar from page when the window
    /// sits at the QA bottom-left (x ~= 0, the shipped Swift scenario's
    /// placement). Data scenarios run the user path — the window is
    /// centred (x ~= 396) — where the sidebar shell also passes > 240
    /// and is walked first, so the runner helper reads the sidebar
    /// (max_y == 0) and page predicates can never move. Offsetting the
    /// same 240 threshold by the live frame x restores the intended
    /// discrimination at any placement.
    func dataPageShell() -> [String: Any]? {
        guard let frame = runner.settingsWindowFrame(), frame.count == 4 else { return nil }
        let frameX = frame[0].doubleValue
        let entries = (runner.command("scroll-state")["result"] as? [[String: Any]]) ?? []
        return entries.first {
            (($0["x"] as? NSNumber)?.doubleValue ?? 0) > frameX + 240 &&
            ($0["max_y"] as? NSNumber) != nil
        }
    }

    /// The page shell's scroll offset when the page actually overflows
    /// (max_y > 0), mirroring `VSRunner.settingsPageScroll` but on the
    /// window-locally selected shell.
    func dataPageScroll() -> (y: Double, maxY: Double)? {
        guard let shell = dataPageShell(),
              let y = (shell["offset_y"] as? NSNumber)?.doubleValue,
              let maxY = (shell["max_y"] as? NSNumber)?.doubleValue, maxY > 0 else { return nil }
        return (y, maxY)
    }

    // The app-side compact-time probe (scripts/vsession-compact-time-hidden.sh)
    // writes one `COMPACT_TIME_PROBE result ...` line to app.log per run; the
    // row is present only when that probe reports ok=true.
    func compactTimeRowPresent() -> Bool {
        guard let text = try? String(contentsOfFile: runner.session.runDir + "/app.log",
                                     encoding: .utf8) else { return false }
        return text.split(separator: "\n").contains {
            $0.hasPrefix("COMPACT_TIME_PROBE result ") && $0.contains("ok=true")
        }
    }

    // REG-T155's page-first order, read from the product log exactly as
    // scenarioRegT155 does: the sidebar select (key=false) precedes the key
    // commit, which precedes the handover.
    func firstClickPageBeforeKey() -> Bool {
        let logPath = runner.session.dataDir + "/Logs/Glance.log"
        let lines = ((try? String(contentsOfFile: logPath, encoding: .utf8)) ?? "")
            .split(separator: "\n").map(String.init)
        let afterClick = Array(lines.dropFirst(firstClickLogLineCount))
        guard let selectIndex = afterClick.lastIndex(where: {
            $0.contains("code=settings.sidebar_select") && $0.contains("row=\(firstClickRow)")
        }), let commitIndex = afterClick.firstIndex(where: {
            $0.contains("code=settings.key") && $0.contains("stage=commit")
        }), let handoverIndex = afterClick.firstIndex(where: {
            $0.contains("code=settings.key") && $0.contains("stage=handover")
        }) else { return false }
        return selectIndex < commitIndex && commitIndex < handoverIndex
            && afterClick[selectIndex].contains("key=false")
    }

    func clickSidebarRow(_ step: DataStep) throws {
        guard let row = step.row else {
            throw fail("click-sidebar-row step is missing row")
        }
        firstClickRow = row
        let logPath = runner.session.dataDir + "/Logs/Glance.log"
        firstClickLogLineCount = ((try? String(contentsOfFile: logPath, encoding: .utf8)) ?? "")
            .split(separator: "\n").count
        let rowInfo = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any]
        var rowPoint: CGPoint?
        if let numbers = rowInfo?["frame"] as? [NSNumber], numbers.count == 4,
           numbers[2].doubleValue > 0 {
            // Row centres are one row height apart; row 1 sits 1.5 heights below
            // the first row's top, as in scenarioRegT155.
            rowPoint = CGPoint(
                x: numbers[0].doubleValue + numbers[2].doubleValue / 2,
                y: numbers[1].doubleValue + numbers[3].doubleValue * (Double(row) + 0.5))
        } else if let frame = runner.settingsWindowFrame() {
            let top = screenPointSize().height - (frame[1].doubleValue + frame[3].doubleValue)
            rowPoint = CGPoint(x: frame[0].doubleValue + 100, y: top + 127 + 30 * Double(row))
        }
        if let rowPoint {
            runner.record(.routedSettingsClick)
            _ = try? runner.driver.click(rowPoint, steps: 6, right: false, clicks: 1)
            runner.sleep(0.6)
        }
    }

    func pressKey(_ step: DataStep) throws {
        guard let code = step.code, let flags = step.flags else {
            throw fail("key step is missing code or flags")
        }
        guard (0...65535).contains(code) else {
            throw fail("key step code \(code) exceeds u16::MAX")
        }
        var cgFlags: CGEventFlags = []
        for flag in flags {
            switch flag {
            case "command": cgFlags.insert(.maskCommand)
            case "shift": cgFlags.insert(.maskShift)
            case "alternate": cgFlags.insert(.maskAlternate)
            case "control": cgFlags.insert(.maskControl)
            default: throw fail("key step has unknown flag \(flag)")
            }
        }
        firstResponderBefore = runner.state()["first_responder"] as? String ?? ""
        keyLogOffset = runner.logNext()
        if code == 53 { closeLogOffset = keyLogOffset }
        runner.record(.keyboard)
        _ = try? runner.driver.key(UInt16(code), flags: cgFlags)
    }

    func hoverSidebarRow() {
        let info = runner.command("ax-find GlanceSettingsSidebarRow")["result"] as? [String: Any] ?? [:]
        sidebarHoverBefore = (info["hovered"] as? NSNumber)?.boolValue ?? false
        var point: CGPoint?
        if let numbers = info["frame"] as? [NSNumber], numbers.count == 4,
           numbers[2].doubleValue > 0 {
            point = CGPoint(x: numbers[0].doubleValue + numbers[2].doubleValue / 2,
                            y: numbers[1].doubleValue + numbers[3].doubleValue / 2)
        } else if let frame = runner.settingsWindowFrame() {
            let top = screenPointSize().height - (frame[1].doubleValue + frame[3].doubleValue)
            point = CGPoint(x: frame[0].doubleValue + 100, y: top + 127)
        }
        if let point { _ = try? runner.driver.move(to: point, steps: 6) }
        runner.sleep(0.25)
    }

    func scrollSettings(_ step: DataStep) throws {
        guard let dy = step.dy else {
            throw fail("scroll-settings step is missing dy")
        }
        guard (-32768...32767).contains(dy) else {
            throw fail("scroll-settings dy \(dy) does not fit Int32 wheel delta")
        }
        // Mirror Swift's shell-ready wait (scenarioSettingsScroll):
        // after a resize the clip may not have re-laid-out yet, and a
        // wheel posted in that window lands on a shell with max_y == 0
        // and is inert. Wait until the page shell actually overflows.
        _ = runner.waitFor(2.0) { self.dataPageScroll() != nil }
        pageOffsetBefore = dataPageScroll()?.y
            ?? (dataPageShell()?["offset_y"] as? NSNumber)?.doubleValue
        // Wheel at the page shell's own centre (scroll-state screen
        // coords: x AppKit, y CG-top). A fixed frame-relative point
        // (frameX+250) sits only ~4pt inside the shell's leading edge
        // (shell x = frameX+246 for the 450-wide pane), where padding
        // drift puts the hit on the detail container instead of the
        // scroll view and the wheel never moves the offset.
        let point: CGPoint
        if let shell = dataPageShell(),
           let sx = (shell["x"] as? NSNumber)?.doubleValue,
           let sy = (shell["y"] as? NSNumber)?.doubleValue,
           let sw = (shell["w"] as? NSNumber)?.doubleValue,
           let sh = (shell["h"] as? NSNumber)?.doubleValue, sw > 0, sh > 0 {
            point = CGPoint(x: sx + sw / 2, y: sy + sh / 2)
        } else {
            let frame = runner.settingsWindowFrame()
            let top = frame.map { screenPointSize().height - ($0[1].doubleValue + $0[3].doubleValue) } ?? 549
            let x = frame.map { $0[0].doubleValue + 250 } ?? 250
            point = CGPoint(x: x, y: top + 181)
        }
        runner.scrollSettingsPage(dy: Int32(dy), at: point)
    }

    func resizeSettings(_ step: DataStep) throws {
        guard let width = step.width, let height = step.height else {
            throw fail("resize-settings step is missing width or height")
        }
        _ = runner.command("settings-resize \(width) \(height)")
        runner.sleep(0.35)
    }

    func captureSettings() {
        let captureDir = URL(fileURLWithPath: runner.session.runDir)
            .appendingPathComponent("capture-data/\(spec.name)").path
        let capture = (try? runner.driver.capture(captureDir)) ?? [:]
        let captures = capture["captures"] as? [[String: Any]] ?? []
        let settingsWindow = runner.stateWindows().first {
            ($0["class"] as? String) == "GlanceSettingsWindow"
        }.flatMap { ($0["window"] as? NSNumber)?.intValue } ?? 0
        let candidates = captures.filter {
            (($0["window"] as? NSNumber)?.intValue ?? 0) == settingsWindow
        }
        captureHasContentNow = candidates.contains { runner.captureHasContent($0) }
    }

    func captureNotch(_ step: DataStep) throws {
        guard let label = step.label else {
            throw fail("capture-notch step is missing label")
        }
        guard !label.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !label.contains("/"), !label.contains("\\"),
              label != ".", label != "..",
              label.rangeOfCharacter(from: .whitespacesAndNewlines) == nil else {
            throw fail("capture-notch label \(label) must be one path component")
        }
        let captureDir = URL(fileURLWithPath: runner.session.runDir)
            .appendingPathComponent("capture-data/\(spec.name)/\(label)").path
        let captures = runner.captureSettledNotch(captureDir)
        // The hidden-flow notch-capture rule: a settled ok panel at least
        // 1000 pt wide. Opacity alone never certifies a notch capture.
        notchCaptureHasContentNow = captures.contains {
            (($0["ok"] as? NSNumber)?.boolValue ?? false)
                && (($0["width"] as? NSNumber)?.intValue ?? 0) >= 1000
        }
    }

    func execute(_ step: DataStep) throws {
        switch step.kind {
        case "resign":
            _ = runner.ensureInactiveForUserOpen()
        case "activate":
            runner.record(.activationRequest)
            _ = runner.activateForHiddenRoute()
        case "hover-notch":
            runner.notchHover()
        case "park-pointer":
            // The shipped reset move (prepareForNextChainedScenario and the
            // shelf-hotkey scenario park at the same point with 8 steps).
            _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 8)
        case "hover-edge":
            guard let x = step.x, let y = step.y else {
                throw fail("hover-edge step is missing x or y")
            }
            runner.record(.notchHover)
            _ = try? runner.driver.move(to: CGPoint(x: 900, y: 600), steps: 4)
            _ = try? runner.driver.move(to: CGPoint(x: Double(x), y: Double(y)), steps: 20)
        case "private-paste":
            guard let text = step.text,
                  !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw fail("private-paste step text must be non-empty")
            }
            _ = runner.privatePaste(text)
        case "hotkey-paste":
            runner.hotkeyPaste()
        case "capture-notch":
            try captureNotch(step)
        case "check-hotkey-active":
            guard let expected = step.expected, let checkId = step.checkId else {
                throw fail("check-hotkey-active step is missing expected or check_id")
            }
            let activeCount = runner.hotkeyActiveCount()
            runner.check(checkId, (activeCount > 0) == expected,
                         ["expected": expected, "active_count": activeCount])
        case "click-gear":
            runner.gearClick()
        case "open-status-menu":
            _ = runner.openSettingsViaStatusMenu()
        case "click-toggle":
            toggleBefore = runner.toggleValue()
            _ = runner.clickToggle()
        case "click-sidebar-row":
            try clickSidebarRow(step)
        case "click-settings-body":
            _ = runner.clickSettingsBodyToKey()
        case "hover-sidebar-row":
            hoverSidebarRow()
        case "key":
            try pressKey(step)
        case "scroll-settings":
            try scrollSettings(step)
        case "resize-settings":
            try resizeSettings(step)
        case "close-settings":
            closeLogOffset = runner.logNext()
            _ = try? runner.driver.key(53, flags: [])
        case "capture-settings":
            captureSettings()
        case "check-unroutable":
            guard let checkId = step.checkId else {
                throw fail("check-unroutable step is missing check_id")
            }
            let (ok, detail) = runner.unroutable()
            runner.check(checkId, ok, detail)
        case "check-below-wallpaper":
            guard let checkId = step.checkId else {
                throw fail("check-below-wallpaper step is missing check_id")
            }
            let (ok, detail) = runner.belowWallpaper()
            runner.check(checkId, ok, detail)
        case "wait-for":
            guard let predicate = step.predicate, let timeoutMs = step.timeoutMs,
                  let checkId = step.checkId else {
                throw fail("wait-for step is missing predicate, timeout_ms or check_id")
            }
            guard timeoutMs > 0 && timeoutMs <= 30_000 else {
                throw fail("wait-for timeout_ms \(timeoutMs) out of range (0, 30000]")
            }
            if predicate.kind == "app-active" && spec.activationDebug != nil {
                // scenarioActivation records the activation request it asserts;
                // the data-file validator counts this wait the same way.
                runner.record(.activationRequest)
            }
            let ok = runner.waitFor(Double(timeoutMs) / 1000.0) { self.evaluate(predicate) }
            runner.check(checkId, ok, [:])
        case "timed-wait":
            guard let ms = step.ms, let reason = step.reason else {
                throw fail("timed-wait step is missing ms or reason")
            }
            guard spec.testsTimeItself else {
                throw fail("timed-wait requires tests_time_itself=true")
            }
            guard !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw fail("timed-wait requires a non-empty reason")
            }
            guard ms > 0 && ms <= 30_000 else {
                throw fail("timed-wait ms \(ms) out of range (0, 30000]")
            }
            runner.sleep(Double(ms) / 1000.0)
        case "assert":
            guard let checkId = step.checkId, let predicate = step.predicate else {
                throw fail("assert step is missing check_id or predicate")
            }
            if predicate.kind == "settings-non-key" {
                // The shipped #155 assertion records its own fixed-id check;
                // when this assert carries that same id, do not record it twice.
                let settingsWindow = runner.verifyNonKeySettingsOpen()
                if checkId != "settings_open_stays_non_key" {
                    runner.check(checkId, settingsWindow != 0 && evaluate(predicate), [:])
                }
            } else {
                runner.check(checkId, evaluate(predicate), [:])
            }
        default:
            throw fail("unknown data scenario step kind \(step.kind)")
        }
    }
}

// Pre-parse used by main.swift before `startSession`, so the session starts
// with the spec's exact settingsQa/activationDebug. Applies the same
// unknown-key rejection as execution; there is no second lax decoder.
func loadDataScenarioSpec(atPath path: String) throws -> DataScenarioSpec {
    let data = try Data(contentsOf: URL(fileURLWithPath: path))
    try dataScenarioRejectUnknownKeys(data)
    return try JSONDecoder().decode(DataScenarioSpec.self, from: data)
}

func runDataScenario(atPath path: String, runner: VSRunner) throws -> Bool {
    let spec = try loadDataScenarioSpec(atPath: path)
    guard !spec.name.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
        throw fail("data scenario name must be non-empty")
    }
    guard !spec.steps.isEmpty else {
        throw fail("data scenario steps must be non-empty")
    }
    // Mirror the Rust validator's headline rules so a weakened file fails
    // loudly on the Mac instead of executing a QA shortcut by accident.
    let activationContract = spec.name == "activation" && spec.settingsQa
        && spec.activationDebug == "immediate"
    // compact-time mirrors its proven script launch (vsessionctl
    // defaults: QA on, --activation-debug immediate); identical narrow
    // pairing in Rust and Swift, rejected for every other name.
    let compactTimeContract = spec.name == "compact-time" && spec.settingsQa
        && spec.activationDebug == "immediate"
    let launchContract = activationContract || compactTimeContract
    if spec.settingsQa && !launchContract {
        throw fail("data scenario settings_qa=true rejected on a user-path scenario")
    }
    if let activationDebug = spec.activationDebug,
       !(activationDebug == "immediate" && launchContract) {
        throw fail("data scenario activation_debug \(activationDebug) requires a launch contract")
    }
    guard runner.settingsQa == spec.settingsQa else {
        throw fail("runner settings_qa \(runner.settingsQa) does not match scenario settings_qa \(spec.settingsQa)")
    }
    let interpreter = DataScenarioInterpreter(spec: spec, runner: runner)
    for step in spec.steps {
        try interpreter.execute(step)
    }
    let exercised = Set(runner.paths.map { $0.rawValue })
    let missing = Set(spec.requiredPaths).subtracting(exercised)
    runner.check("declared_paths_exercised", missing.isEmpty,
                 ["missing": missing.sorted(), "exercised": exercised.sorted()])
    return !runner.checks.isEmpty && runner.checks.allSatisfy { $0.ok }
}
