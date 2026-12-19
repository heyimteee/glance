import Foundation
import AppKit
import CoreGraphics

func sessionObject(_ session: VSSession) -> [String: Any] {
    guard let data = try? JSONEncoder().encode(session),
          let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
        return [:]
    }
    return object
}

func parsePoint(_ arguments: [String], _ index: Int) throws -> CGPoint {
    guard arguments.count > index + 1, let x = Double(arguments[index]),
          let y = Double(arguments[index + 1]) else {
        throw fail("expected x y coordinates")
    }
    return CGPoint(x: x, y: y)
}

func flag(_ arguments: [String], _ name: String) -> Bool { arguments.contains(name) }

func option(_ arguments: [String], _ name: String) -> String? {
    guard let index = arguments.firstIndex(of: name), arguments.count > index + 1 else { return nil }
    return arguments[index + 1]
}

func positional(_ arguments: [String]) -> [String] {
    var result: [String] = []
    var skip = false
    for (index, argument) in arguments.enumerated() {
        if skip { skip = false; continue }
        if argument.hasPrefix("--") {
            if ["--id", "--app", "--dylib", "--pid", "--at", "--slot", "--session"].contains(argument) { skip = true }
            continue
        }
        if index > 0, ["--id", "--app", "--dylib", "--pid", "--at", "--slot", "--session"].contains(arguments[index - 1]) {
            continue
        }
        result.append(argument)
    }
    return result
}

let usage = "usage: vsessionctl start|stop|move|click|key|type|scroll|rightclick|route|cmd|capture|menu|windows|stack|focus|ax|preflight|state|stats|grant|resign|activate|hide|enforce|peer-stop|peer-activate|peer-list|batch"

/// One command's answer plus the session the next command in a batch must use.
///
/// A single invocation discards `session` and `sessionGone`; a batch keeps them so every line
/// goes through the same handlers and the same session. `start` replaces the session, `stop`
/// ends it.
struct VSCommandResult {
    let object: [String: Any]
    let session: VSSession?
    let sessionGone: Bool

    init(_ object: [String: Any], session: VSSession? = nil, sessionGone: Bool = false) {
        self.object = object
        self.session = session
        self.sessionGone = sessionGone
    }
}

/// Resolves the session for one command. Single mode loads it from disk (today's behaviour,
/// including the `route`/`windows` fallbacks); batch mode returns the session it loaded once.
typealias VSSessionSource = () throws -> VSSession

func runCommand(_ arguments: [String], sessionSource: VSSessionSource,
                slot: Int? = nil) throws -> VSCommandResult {
    guard let command = arguments.first else {
        return VSCommandResult(["ok": false, "error": usage])
    }
    let rest = Array(arguments.dropFirst())

    switch command {
    case "start":
        guard let app = option(rest, "--app") ?? rest.first(where: { !$0.hasPrefix("--") }) else {
            throw fail("start needs --app <Glance.app>")
        }
        let id = option(rest, "--id") ?? "run"
        let hidden = !flag(rest, "--visible")
        if !hidden {
            guard let approval = option(rest, "--user-approved-away"), !approval.isEmpty,
                  !approval.hasPrefix("--") else {
                throw fail("visible mode requires --user-approved-away <token>")
            }
            setenv("GLANCE_USER_APPROVED_AWAY", approval, 1)
        }
        let defaultDylib = URL(fileURLWithPath: CommandLine.arguments[0])
            .deletingLastPathComponent().appendingPathComponent("vpointer.dylib").path
        let dylib = option(rest, "--dylib") ?? ProcessInfo.processInfo.environment["VSESSION_DYLIB"] ?? defaultDylib
        let activationDebug = option(rest, "--activation-debug")
        var extraEnv: [String: String] = [:]
        var index = 0
        while index + 1 < rest.count {
            if rest[index] == "--env", let split = rest[index + 1].split(separator: "=", maxSplits: 1).first {
                let value = rest[index + 1].dropFirst(split.count + 1)
                extraEnv[String(split)] = String(value)
                index += 2
                continue
            }
            index += 1
        }
        var config: [String: String] = [:]
        index = 0
        while index + 1 < rest.count {
            if rest[index] == "--config",
               let split = rest[index + 1].split(separator: "=", maxSplits: 1).first {
                let value = rest[index + 1].dropFirst(split.count + 1)
                config[String(split)] = String(value)
                index += 2
                continue
            }
            index += 1
        }
        var appArgs: [String] = []
        index = 0
        while index + 1 < rest.count {
            if rest[index] == "--arg" {
                appArgs.append(rest[index + 1])
                index += 2
                continue
            }
            index += 1
        }
        let shelfText = option(rest, "--shelf-text")
        var startSlot = slot
        if let rawSlot = option(rest, "--slot") {
            startSlot = try parseSlotValue(rawSlot)
        }
        let session = try startSession(appPath: app, id: id, hidden: hidden, dylib: dylib,
                                      activationDebug: activationDebug, extraEnv: extraEnv,
                                      config: config, appArgs: appArgs, shelfText: shelfText,
                                      settingsQa: !flag(rest, "--no-settings-qa"),
                                      slot: startSlot)
        let preflight: [String: Any]
        do {
            preflight = try sendCommand(session, "preflight", timeout: 10)
        } catch {
            // startSession already preflighted once; if this second
            // command times out, release the just-started session
            // instead of orphaning it (and its slot lock) on exit.
            _ = try? stopSession(session)
            throw error
        }
        return VSCommandResult(["ok": true, "slot": session.slot,
                                "session": sessionObject(session), "preflight": preflight],
                               session: session)

    case "stop":
        let session = try sessionSource()
        let object = try stopSession(session)
        return VSCommandResult(object, sessionGone: true)

    case "move":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        let point = try parsePoint(rest, 0)
        let steps = rest.count > 2 ? Int(rest[2]) ?? 1 : 1
        if flag(rest, "--raw") { driver.routeMode = .raw }
        return VSCommandResult(try driver.move(to: point, steps: steps))

    case "click", "rightclick":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        let point = try parsePoint(rest, 0)
        let steps = rest.count > 2 && Int(rest[2]) != nil ? Int(rest[2])! : 1
        let clicks = flag(rest, "--double") ? 2 : 1
        if flag(rest, "--raw") { driver.routeMode = .raw }
        return VSCommandResult(try driver.click(point, steps: steps, right: command == "rightclick",
                                               clicks: clicks, skipMove: flag(rest, "--still")))

    case "key":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        guard let code = rest.first.flatMap({ UInt16($0) }) else { throw fail("key needs a virtual key code") }
        var flags: CGEventFlags = []
        if flag(rest, "--shift") { flags.insert(.maskShift) }
        if flag(rest, "--cmd") { flags.insert(.maskCommand) }
        if flag(rest, "--option") { flags.insert(.maskAlternate) }
        if flag(rest, "--control") { flags.insert(.maskControl) }
        return VSCommandResult(try driver.key(code, flags: flags))

    case "type":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        return VSCommandResult(try driver.type(rest.joined(separator: " ")))

    case "scroll":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        guard rest.count >= 2, let dx = Int32(rest[0]), let dy = Int32(rest[1]) else {
            throw fail("scroll needs dx dy")
        }
        if flag(rest, "--raw") { driver.routeMode = .raw }
        var point: CGPoint?
        if let at = option(rest, "--at") {
            let parts = at.split(separator: ",").compactMap { Double($0) }
            if parts.count == 2 { point = CGPoint(x: parts[0], y: parts[1]) }
        }
        return VSCommandResult(try driver.scroll(dx: dx, dy: dy, at: point))

    case "nudge":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        let point = rest.count >= 2 ? try parsePoint(rest, 0) : CGPoint(x: 900, y: 8)
        return VSCommandResult(try driver.nudgeGlobal(point))

    case "route":
        let point = try parsePoint(rest, 0)
        if let session = try? sessionSource() {
            return VSCommandResult(VSDriver(session: session).routeObject(point))
        }
        return VSCommandResult(["point": [point.x, point.y]])

    case "cmd":
        let session = try sessionSource()
        let line = rest.joined(separator: " ")
        return VSCommandResult(try sendCommand(session, line, timeout: 10))

    case "capture":
        let session = try sessionSource()
        let driver = VSDriver(session: session)
        let directory = rest.first ?? URL(fileURLWithPath: session.runDir)
            .appendingPathComponent("captures").path
        return VSCommandResult(try driver.capture(directory))

    case "menu":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "menu-action " + rest.joined(separator: " "),
                                               timeout: 5))

    case "windows":
        let pid = option(rest, "--pid").flatMap { Int32($0) }
        let all = flag(rest, "--all")
        let session: VSSession? = all ? nil : (try? sessionSource())
        let target = pid ?? session?.pid
        let windows = windowList(pid: target, onscreenOnly: !all)
        return VSCommandResult(["ok": true, "windows": windows.map { $0.object }])

    case "stack":
        return VSCommandResult(stackObject())

    case "focus", "focusprobe":
        return VSCommandResult(focusObject())

    case "ax":
        let session = try sessionSource()
        guard let sub = rest.first else { throw fail("ax needs dump|press|hit|menu|extras|pressmenu|focused") }
        switch sub {
        case "dump":
            var elements: [[String: Any]] = []
            var summary = ["total": 0, "actionable": 0, "unnamed_actionable": 0]
            for window in axWindows(session.pid) {
                _ = axWalk(window) { element, depth in
                    var object = axDescribe(element)
                    object["depth"] = depth
                    let actions = (object["actions"] as? [String] ?? []).filter {
                        $0 != "AXShowMenu" && $0 != "AXScrollToVisible"
                    }
                    summary["total"]! += 1
                    if !actions.isEmpty {
                        summary["actionable"]! += 1
                        if (object["name"] as? String ?? "").isEmpty &&
                            (object["identifier"] as? String ?? "").isEmpty {
                            summary["unnamed_actionable"]! += 1
                        }
                    }
                    elements.append(object)
                    return false
                }
            }
            return VSCommandResult(["ok": true, "windows": axWindows(session.pid).count,
                                    "elements": elements, "summary": summary])
        case "press":
            return VSCommandResult(axPress(session.pid, needle: rest.dropFirst().joined(separator: " ")))
        case "hit":
            guard let at = option(rest, "--at") ?? rest.dropFirst().first else {
                throw fail("ax hit needs --at x,y")
            }
            let parts = at.split(separator: ",").compactMap { Double($0) }
            guard parts.count == 2 else { throw fail("bad --at") }
            return VSCommandResult(axHitTest(session.pid, point: CGPoint(x: parts[0], y: parts[1])))
        case "extras":
            let item = axExtrasItem(session.pid).map { axDescribe($0) } ?? [:]
            return VSCommandResult(["ok": !item.isEmpty, "item": item])
        case "pressextra":
            return VSCommandResult(axPressExtras(session.pid))
        case "menu":
            return VSCommandResult(["ok": true,
                                    "item": axExtrasItem(session.pid).map { axDescribe($0) } ?? [:]])
        case "menutree":
            guard let bar = axExtrasMenuBar(session.pid) else {
                return VSCommandResult(["ok": false, "error": "no extras bar"])
            }
            var elements: [[String: Any]] = []
            _ = axWalk(bar) { element, depth in
                var object = axDescribe(element)
                object["depth"] = depth
                elements.append(object)
                return false
            }
            return VSCommandResult(["ok": true, "elements": elements])
        case "pressmenu":
            return VSCommandResult(axPressMenuItem(session.pid, item: rest.dropFirst().joined(separator: " ")))
        case "focused":
            return VSCommandResult(axFocused(session.pid))
        default:
            throw fail("unknown ax subcommand")
        }

    case "preflight":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "preflight", timeout: 10))

    case "peer-stop":
        let peers = NSRunningApplication.runningApplications(
            withBundleIdentifier: "com.heyimteee.glance.dev.peer")
        let pids = peers.map { $0.processIdentifier }
        for peer in peers { peer.terminate() }
        return VSCommandResult(["ok": true, "pids": pids])

    case "peer-activate":
        let peerRunning = NSRunningApplication.runningApplications(
            withBundleIdentifier: "com.heyimteee.glance.dev.peer").first
        let ok = peerRunning?.activate(options: [.activateAllWindows]) ?? false
        return VSCommandResult(["ok": ok, "pid": peerRunning?.processIdentifier ?? 0])

    case "peer-list":
        let pids = NSRunningApplication.runningApplications(
            withBundleIdentifier: "com.heyimteee.glance.dev.peer").map { $0.processIdentifier }
        return VSCommandResult(["ok": true, "pids": pids])

    case "state":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "state", timeout: 5))

    case "stats":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "stats", timeout: 5))

    case "grant":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "grant-activation", timeout: 5))

    case "resign":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "resign", timeout: 5))

    case "activate":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "activate", timeout: 5))

    case "hide":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "hide \(rest.first ?? "on")", timeout: 5))

    case "enforce":
        let session = try sessionSource()
        return VSCommandResult(try sendCommand(session, "enforce", timeout: 5))

    case "status":
        let session = try sessionSource()
        let stats = try? sendCommand(session, "stats", timeout: 5)
        return VSCommandResult(["ok": true, "session": sessionObject(session), "focus": focusObject(),
                                "windows": appWindows(session.pid).map { $0.object },
                                "stats": stats?["result"] ?? [:]])
    case "batch":
        throw fail("batch is not a line command; start vsessionctl batch instead")

    default:
        throw fail("unknown command: \(command)")
    }
}

func runCLI() throws {
    var arguments = Array(CommandLine.arguments.dropFirst())
    var explicitSession: String?
    if let index = arguments.firstIndex(of: "--session"), arguments.count > index + 1 {
        explicitSession = arguments[index + 1]
        arguments.removeSubrange(index...(index + 1))
    }
    var explicitSlot: Int?
    if let index = arguments.firstIndex(of: "--slot") {
        guard arguments.count > index + 1 else {
            throw fail("invalid slot: --slot needs a value 0...1 (wallpaper begins at base + 17)")
        }
        explicitSlot = try parseSlotValue(arguments[index + 1])
        arguments.removeSubrange(index...(index + 1))
    }
    guard let command = arguments.first else {
        printJSON(["ok": false, "error": usage])
        return
    }
    if command == "batch" {
        if let explicitSlot { setenv("VSESSION_SLOT", "\(explicitSlot)", 1) }
        let code = try runBatch(explicit: explicitSession)
        if code != 0 { exit(code) }
        return
    }
    let started = Date()
    let outcome = try runCommand(arguments, sessionSource: { try loadSession(explicitSession, slot: explicitSlot) },
                                 slot: explicitSlot)
    printJSON(outcome.object)
    if ProcessInfo.processInfo.environment["VSESSION_TIMING"] != nil {
        let milliseconds = Date().timeIntervalSince(started) * 1000
        let line = "vsession timing command=\(command) dispatch_ms="
            + String(format: "%.1f", milliseconds) + "\n"
        FileHandle.standardError.write(Data(line.utf8))
    }
}

do {
    try runCLI()
} catch {
    printJSON(["ok": false, "error": "\(error)"])
    exit(1)
}
