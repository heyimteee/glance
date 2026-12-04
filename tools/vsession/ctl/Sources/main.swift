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
            if ["--id", "--app", "--dylib", "--pid", "--at"].contains(argument) { skip = true }
            continue
        }
        if index > 0, ["--id", "--app", "--dylib", "--pid", "--at"].contains(arguments[index - 1]) {
            continue
        }
        result.append(argument)
    }
    return result
}

func runCLI() throws {
    var arguments = Array(CommandLine.arguments.dropFirst())
    var explicitSession: String?
    if let index = arguments.firstIndex(of: "--session"), arguments.count > index + 1 {
        explicitSession = arguments[index + 1]
        arguments.removeSubrange(index...(index + 1))
    }
    guard let command = arguments.first else {
        printJSON(["ok": false, "error": "usage: vsessionctl start|stop|move|click|key|type|scroll|rightclick|route|cmd|capture|menu|windows|stack|focus|ax|preflight|state|stats|grant|resign|activate|hide|enforce"])
        return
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
        let session = try startSession(appPath: app, id: id, hidden: hidden, dylib: dylib,
                                      activationDebug: activationDebug, extraEnv: extraEnv,
                                      config: config, appArgs: appArgs, shelfText: shelfText)
        let preflight = try sendCommand(session, "preflight", timeout: 10)
        printJSON(["ok": true, "session": sessionObject(session), "preflight": preflight])

    case "stop":
        let session = try loadSession(explicitSession)
        try stopSession(session)

    case "move":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        let point = try parsePoint(rest, 0)
        let steps = rest.count > 2 ? Int(rest[2]) ?? 1 : 1
        if flag(rest, "--raw") { driver.routeMode = .raw }
        printJSON(try driver.move(to: point, steps: steps))

    case "click", "rightclick":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        let point = try parsePoint(rest, 0)
        let steps = rest.count > 2 && Int(rest[2]) != nil ? Int(rest[2])! : 1
        let clicks = flag(rest, "--double") ? 2 : 1
        if flag(rest, "--raw") { driver.routeMode = .raw }
        printJSON(try driver.click(point, steps: steps, right: command == "rightclick",
                                   clicks: clicks, skipMove: flag(rest, "--still")))

    case "key":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        guard let code = rest.first.flatMap({ UInt16($0) }) else { throw fail("key needs a virtual key code") }
        var flags: CGEventFlags = []
        if flag(rest, "--shift") { flags.insert(.maskShift) }
        if flag(rest, "--cmd") { flags.insert(.maskCommand) }
        if flag(rest, "--option") { flags.insert(.maskAlternate) }
        if flag(rest, "--control") { flags.insert(.maskControl) }
        printJSON(try driver.key(code, flags: flags))

    case "type":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        printJSON(try driver.type(rest.joined(separator: " ")))

    case "scroll":
        let session = try loadSession(explicitSession)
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
        printJSON(try driver.scroll(dx: dx, dy: dy, at: point))

    case "nudge":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        let point = rest.count >= 2 ? try parsePoint(rest, 0) : CGPoint(x: 900, y: 8)
        printJSON(try driver.nudgeGlobal(point))

    case "route":
        let point = try parsePoint(rest, 0)
        if let session = try? loadSession(explicitSession) {
            printJSON(VSDriver(session: session).routeObject(point))
        } else {
            printJSON(["point": [point.x, point.y]])
        }

    case "cmd":
        let session = try loadSession(explicitSession)
        let line = rest.joined(separator: " ")
        printJSON(try sendCommand(session, line, timeout: 10))

    case "capture":
        let session = try loadSession(explicitSession)
        let driver = VSDriver(session: session)
        let directory = rest.first ?? URL(fileURLWithPath: session.runDir)
            .appendingPathComponent("captures").path
        printJSON(try driver.capture(directory))

    case "menu":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "menu-action " + rest.joined(separator: " "), timeout: 5))

    case "windows":
        let pid = option(rest, "--pid").flatMap { Int32($0) }
        let all = flag(rest, "--all")
        let session = all ? nil : (try? loadSession(explicitSession))
        let target = pid ?? session?.pid
        let windows = windowList(pid: target, onscreenOnly: !all)
        printJSON(["ok": true, "windows": windows.map { $0.object }])

    case "stack":
        printJSON(stackObject())

    case "focus", "focusprobe":
        printJSON(focusObject())

    case "ax":
        let session = try loadSession(explicitSession)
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
            printJSON(["ok": true, "windows": axWindows(session.pid).count,
                       "elements": elements, "summary": summary])
        case "press":
            printJSON(axPress(session.pid, needle: rest.dropFirst().joined(separator: " ")))
        case "hit":
            guard let at = option(rest, "--at") ?? rest.dropFirst().first else {
                throw fail("ax hit needs --at x,y")
            }
            let parts = at.split(separator: ",").compactMap { Double($0) }
            guard parts.count == 2 else { throw fail("bad --at") }
            printJSON(axHitTest(session.pid, point: CGPoint(x: parts[0], y: parts[1])))
        case "extras":
            let item = axExtrasItem(session.pid).map { axDescribe($0) } ?? [:]
            printJSON(["ok": !item.isEmpty, "item": item])
        case "pressextra":
            printJSON(axPressExtras(session.pid))
        case "menu":
            printJSON(["ok": true, "item": axExtrasItem(session.pid).map { axDescribe($0) } ?? [:]])
        case "menutree":
            guard let bar = axExtrasMenuBar(session.pid) else {
                printJSON(["ok": false, "error": "no extras bar"])
                return
            }
            var elements: [[String: Any]] = []
            _ = axWalk(bar) { element, depth in
                var object = axDescribe(element)
                object["depth"] = depth
                elements.append(object)
                return false
            }
            printJSON(["ok": true, "elements": elements])
        case "pressmenu":
            printJSON(axPressMenuItem(session.pid, item: rest.dropFirst().joined(separator: " ")))
        case "focused":
            printJSON(axFocused(session.pid))
        default:
            throw fail("unknown ax subcommand")
        }

    case "preflight":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "preflight", timeout: 10))

    case "peer-activate":
        let peerRunning = NSRunningApplication.runningApplications(
            withBundleIdentifier: "com.heyimteee.glance.dev.peer").first
        let ok = peerRunning?.activate(options: [.activateAllWindows]) ?? false
        printJSON(["ok": ok, "pid": peerRunning?.processIdentifier ?? 0])

    case "real-click":
        let point = try parsePoint(rest, 0)
        let cursor = CGEvent(source: nil)?.location ?? .zero
        for down in [true, false] {
            let type: CGEventType = down ? .leftMouseDown : .leftMouseUp
            guard let event = CGEvent(mouseEventSource: nil, mouseType: type,
                                      mouseCursorPosition: point, mouseButton: .left) else { continue }
            event.post(tap: .cghidEventTap)
            Thread.sleep(forTimeInterval: 0.06)
        }
        CGEvent(mouseEventSource: nil, mouseType: .mouseMoved,
                mouseCursorPosition: cursor, mouseButton: .left)?.post(tap: .cghidEventTap)
        printJSON(["ok": true, "point": [point.x, point.y], "restored": [cursor.x, cursor.y]])

    case "state":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "state", timeout: 5))

    case "stats":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "stats", timeout: 5))

    case "grant":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "grant-activation", timeout: 5))

    case "resign":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "resign", timeout: 5))

    case "activate":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "activate", timeout: 5))

    case "hide":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "hide \(rest.first ?? "on")", timeout: 5))

    case "enforce":
        let session = try loadSession(explicitSession)
        printJSON(try sendCommand(session, "enforce", timeout: 5))

    case "status":
        let session = try loadSession(explicitSession)
        let stats = try? sendCommand(session, "stats", timeout: 5)
        printJSON(["ok": true, "session": sessionObject(session), "focus": focusObject(),
                   "windows": appWindows(session.pid).map { $0.object },
                   "stats": stats?["result"] ?? [:]])

    default:
        throw fail("unknown command: \(command)")
    }
}

do {
    try runCLI()
} catch {
    printJSON(["ok": false, "error": "\(error)"])
    exit(1)
}
