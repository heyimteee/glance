import Foundation
import AppKit
import CoreGraphics
import Darwin

typealias VSMainCID = @convention(c) () -> Int32
typealias VSFindWindow = @convention(c) (Int32, Int32, Int32, Int32,
                                         UnsafeMutablePointer<CGPoint>,
                                         UnsafeMutablePointer<CGPoint>,
                                         UnsafeMutablePointer<UInt32>,
                                         UnsafeMutablePointer<Int32>) -> Int32
typealias VSConnPID = @convention(c) (Int32, UnsafeMutablePointer<pid_t>) -> Int32
typealias VSSetWindowLocation = @convention(c) (CGEvent, CGPoint) -> Void

enum VSEventTag {
    static let local: Int64 = 0x474C4E4C
    static let global: Int64 = 0x474C4E47
    static let raw: Int64 = 0x474C4E52
}

struct VSRoute {
    let wid: UInt32
    let pid: pid_t
    let layer: Int
    let local: CGPoint
}

final class VSDriver {
    let session: VSSession
    private let sky: UnsafeMutableRawPointer?
    private let mainCID: VSMainCID?
    private let findWindow: VSFindWindow?
    private let connPID: VSConnPID?
    private let setWindowLocation: VSSetWindowLocation?
    private var cursor: CGPoint
    private var virtualButtons: UInt = 0
    private let statePath: String

    init(session: VSSession) {
        self.session = session
        sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
        mainCID = Self.symbol(sky, "SLSMainConnectionID", VSMainCID.self)
        findWindow = Self.symbol(sky, "SLSFindWindowAndOwner", VSFindWindow.self)
        connPID = Self.symbol(sky, "SLSConnectionGetPID", VSConnPID.self)
        let cg = dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics", RTLD_NOW)
        setWindowLocation = Self.symbol(cg, "CGEventSetWindowLocation", VSSetWindowLocation.self)
        statePath = URL(fileURLWithPath: session.runDir)
            .appendingPathComponent("vp.state").path
        let cursorFile = URL(fileURLWithPath: session.runDir).appendingPathComponent("cursor")
        let text = (try? String(contentsOf: cursorFile, encoding: .utf8)) ?? ""
        let parts = text.split(separator: " ").compactMap { Double($0) }
        cursor = parts.count == 2 ? CGPoint(x: parts[0], y: parts[1]) : CGPoint(x: 900, y: 600)
        writeState(cursor)
    }

    private func writeState(_ topLeft: CGPoint) {
        let appKit = appKitPoint(topLeft)
        let text = "\(appKit.x) \(appKit.y) \(virtualButtons)"
        try? text.write(toFile: statePath, atomically: true, encoding: .utf8)
    }

    func setStateForTest(_ topLeft: CGPoint, buttons: UInt = 0) {
        virtualButtons = buttons
        writeState(topLeft)
    }

    private static func symbol<T>(_ handle: UnsafeMutableRawPointer?, _ name: String, _ type: T.Type) -> T? {
        guard let handle, let pointer = dlsym(handle, name) else { return nil }
        return unsafeBitCast(pointer, to: T.self)
    }

    func saveCursor() {
        let file = URL(fileURLWithPath: session.runDir).appendingPathComponent("cursor")
        try? "\(cursor.x) \(cursor.y)".write(to: file, atomically: true, encoding: .utf8)
    }

    func route(_ point: CGPoint) -> VSRoute? {
        guard let mainCID, let findWindow, let connPID else { return nil }
        var screen = point
        var local = CGPoint.zero
        var wid: UInt32 = 0
        var owner: Int32 = 0
        var pid: pid_t = 0
        _ = findWindow(mainCID(), 0, 1, 0, &screen, &local, &wid, &owner)
        _ = connPID(owner, &pid)
        var layer = Int.min
        if wid != 0,
           let info = CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(wid)) as? [[String: Any]],
           let first = info.first {
            layer = (first[kCGWindowLayer as String] as? NSNumber)?.intValue ?? Int.min
            if let bounds = first[kCGWindowBounds as String] as? [String: Double],
               let x = bounds["X"], let y = bounds["Y"] {
                local = CGPoint(x: point.x - x, y: point.y - y)
            }
        }
        return VSRoute(wid: wid, pid: pid, layer: layer, local: local)
    }

    private func guardVisible() throws {
        if !session.hidden {
            let approval = ProcessInfo.processInfo.environment["GLANCE_USER_APPROVED_AWAY"] ?? ""
            guard !approval.isEmpty else {
                throw fail("visible-mode input requires --user-approved-away <token>")
            }
        }
    }

    /// Delivers one event to the session app. `VSESSION_INJECT=inproc` (a Stage test session,
    /// where macOS drops CGEventPostToPid for an off-console app) hands the exact serialised event
    /// to the dylib's command FIFO, which posts it through the app's own queue.
    private func deliver(_ event: CGEvent) {
        guard ProcessInfo.processInfo.environment["VSESSION_INJECT"] == "inproc" else {
            event.postToPid(session.pid)
            return
        }
        guard let data = event.data else { return }
        let tag = event.getIntegerValueField(.eventSourceUserData)
        sendCommandNoWait(session, "inject-cg \(tag) \((data as Data).base64EncodedString())")
    }

    private func currentRealCursor() -> CGPoint {
        CGEvent(source: nil)?.location ?? .zero
    }

    private func appKitPoint(_ topLeft: CGPoint) -> CGPoint {
        CGPoint(x: topLeft.x, y: screenPointSize().height - topLeft.y)
    }

    private func buildWindowEvent(type: NSEvent.EventType, point: CGPoint, route: VSRoute,
                                  clicks: Int) -> CGEvent? {
        guard let info = CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(route.wid)) as? [[String: Any]],
              let first = info.first,
              let bounds = first[kCGWindowBounds as String] as? [String: Double],
              let x = bounds["X"], let y = bounds["Y"], let height = bounds["Height"] else {
            return nil
        }
        let local = CGPoint(x: point.x - x, y: height - (point.y - y))
        let event = NSEvent.mouseEvent(
            with: type, location: local, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
            windowNumber: Int(route.wid), context: nil, eventNumber: 0, clickCount: clicks,
            pressure: type == .leftMouseDown || type == .rightMouseDown ? 1 : 0)
        guard let built = event?.cgEvent, let copy = built.copy() else { return nil }
        copy.location = point
        return copy
    }

    private func post(_ event: CGEvent, tag: Int64, route: VSRoute?, point: CGPoint,
                      updateState: Bool = true) {
        if updateState { writeState(point) }
        event.setIntegerValueField(.eventSourceUserData, value: tag)
        if tag == VSEventTag.local, let route {
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(route.wid))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(route.wid))
            setWindowLocation?(event, route.local)
        }
        deliver(event)
    }

    private func mouseEvent(type: CGEventType, point: CGPoint, button: CGMouseButton,
                            clicks: Int64) -> CGEvent? {
        CGEvent(mouseEventSource: CGEventSource(stateID: .privateState), mouseType: type,
                mouseCursorPosition: point, mouseButton: button)
    }

    private func postMouse(type: CGEventType, nsType: NSEvent.EventType, point: CGPoint,
                           button: CGMouseButton, clicks: Int64) {
        guard let source = mouseEvent(type: type, point: point, button: button, clicks: clicks) else { return }
        switch type {
        case .leftMouseDown, .leftMouseDragged: virtualButtons |= 1
        case .leftMouseUp: virtualButtons &= ~1
        case .rightMouseDown, .rightMouseDragged: virtualButtons |= 2
        case .rightMouseUp: virtualButtons &= ~2
        default: break
        }
        source.setIntegerValueField(.mouseEventClickState, value: clicks)
        if session.hidden || routeMode == .raw {
            post(source, tag: VSEventTag.raw, route: nil, point: point)
            return
        }
        let route = self.route(point)
        if let route, route.pid == session.pid,
           let built = buildWindowEvent(type: nsType, point: point, route: route,
                                        clicks: Int(clicks)) {
            built.setIntegerValueField(.mouseEventClickState, value: clicks)
            post(built, tag: VSEventTag.local, route: route, point: point)
        } else {
            post(source, tag: VSEventTag.global, route: nil, point: point)
        }
    }

    enum RouteMode { case auto, raw }
    var routeMode: RouteMode = .auto

    @discardableResult
    func move(to point: CGPoint, steps: Int) throws -> [String: Any] {
        try guardVisible()
        let realBefore = currentRealCursor()
        let count = max(steps, 1)
        let start = cursor
        for index in 1...count {
            let t = Double(index) / Double(count)
            let next = CGPoint(x: start.x + (point.x - start.x) * t,
                               y: start.y + (point.y - start.y) * t)
            postMouse(type: .mouseMoved, nsType: .mouseMoved, point: next, button: .left, clicks: 0)
            Thread.sleep(forTimeInterval: 0.016)
        }
        cursor = point
        saveCursor()
        let moved = currentRealCursor() != realBefore
        return ["ok": true, "action": "move", "point": [point.x, point.y],
                "real_cursor_moved": moved, "front": focusObject()["front"] ?? "?"]
    }

    @discardableResult
    func click(_ point: CGPoint, steps: Int, right: Bool, clicks: Int,
               skipMove: Bool = false) throws -> [String: Any] {
        try guardVisible()
        let realBefore = currentRealCursor()
        if !skipMove { _ = try move(to: point, steps: steps) }
        let button: CGMouseButton = right ? .right : .left
        let down: CGEventType = right ? .rightMouseDown : .leftMouseDown
        let up: CGEventType = right ? .rightMouseUp : .leftMouseUp
        let nsDown: NSEvent.EventType = right ? .rightMouseDown : .leftMouseDown
        let nsUp: NSEvent.EventType = right ? .rightMouseUp : .leftMouseUp
        for _ in 0..<max(clicks, 1) {
            Thread.sleep(forTimeInterval: 0.06)
            postMouse(type: down, nsType: nsDown, point: point, button: button, clicks: Int64(clicks))
            Thread.sleep(forTimeInterval: 0.06)
            postMouse(type: up, nsType: nsUp, point: point, button: button, clicks: Int64(clicks))
            Thread.sleep(forTimeInterval: 0.04)
        }
        Thread.sleep(forTimeInterval: 0.15)
        let moved = currentRealCursor() != realBefore
        return ["ok": true, "action": right ? "rightclick" : "click",
                "point": [point.x, point.y], "real_cursor_moved": moved,
                "front": focusObject()["front"] ?? "?"]
    }

    @discardableResult
    func key(_ code: UInt16, flags: CGEventFlags) throws -> [String: Any] {
        try guardVisible()
        for down in [true, false] {
            guard let event = CGEvent(keyboardEventSource: CGEventSource(stateID: .privateState),
                                      virtualKey: code, keyDown: down) else { continue }
            event.flags = flags
            event.setIntegerValueField(.eventSourceUserData, value: VSEventTag.local)
            deliver(event)
            Thread.sleep(forTimeInterval: 0.03)
        }
        Thread.sleep(forTimeInterval: 0.15)
        return ["ok": true, "action": "key", "keycode": code,
                "flags": flags.rawValue, "front": focusObject()["front"] ?? "?"]
    }

    @discardableResult
    func type(_ text: String) throws -> [String: Any] {
        try guardVisible()
        let units = Array(text.utf16)
        for unit in units {
            for down in [true, false] {
                guard let event = CGEvent(keyboardEventSource: CGEventSource(stateID: .privateState),
                                          virtualKey: 0, keyDown: down) else { continue }
                var value = unit
                event.keyboardSetUnicodeString(stringLength: 1, unicodeString: &value)
                event.setIntegerValueField(.eventSourceUserData, value: VSEventTag.local)
                deliver(event)
                Thread.sleep(forTimeInterval: 0.012)
            }
        }
        Thread.sleep(forTimeInterval: 0.15)
        return ["ok": true, "action": "type", "characters": units.count]
    }

    @discardableResult
    func scroll(dx: Int32, dy: Int32, at point: CGPoint?) throws -> [String: Any] {
        try guardVisible()
        let target = point ?? cursor
        guard let event = CGEvent(scrollWheelEvent2Source: CGEventSource(stateID: .privateState),
                                  units: .pixel, wheelCount: 2, wheel1: dy, wheel2: dx,
                                  wheel3: 0) else { return ["ok": false] }
        event.location = target
        writeState(target)
        if session.hidden || routeMode == .raw {
            event.setIntegerValueField(.eventSourceUserData, value: VSEventTag.raw)
            deliver(event)
        } else if let route = route(target), route.pid == session.pid {
            event.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(route.wid))
            event.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent,
                                       value: Int64(route.wid))
            setWindowLocation?(event, route.local)
            event.setIntegerValueField(.eventSourceUserData, value: VSEventTag.local)
            deliver(event)
        } else {
            event.setIntegerValueField(.eventSourceUserData, value: VSEventTag.global)
            deliver(event)
        }
        cursor = target
        saveCursor()
        Thread.sleep(forTimeInterval: 0.15)
        return ["ok": true, "action": "scroll", "dx": dx, "dy": dy,
                "point": [target.x, target.y]]
    }

    func nudgeWithoutStateForTest(_ point: CGPoint) throws -> [String: Any] {
        guard let event = mouseEvent(type: .mouseMoved, point: point, button: .left, clicks: 0) else {
            return ["ok": false]
        }
        post(event, tag: VSEventTag.raw, route: nil, point: point, updateState: false)
        return ["ok": true, "action": "nudge_without_state", "point": [point.x, point.y]]
    }

    func nudgeLocal(_ point: CGPoint) throws -> [String: Any] {
        try guardVisible()
        guard let event = mouseEvent(type: .mouseMoved, point: point, button: .left, clicks: 0) else {
            return ["ok": false]
        }
        post(event, tag: VSEventTag.raw, route: nil, point: point)
        return ["ok": true, "action": "nudge_local", "point": [point.x, point.y]]
    }

    func nudgeGlobal(_ point: CGPoint) throws -> [String: Any] {
        try guardVisible()
        guard let event = mouseEvent(type: .mouseMoved, point: point, button: .left, clicks: 0) else {
            return ["ok": false]
        }
        post(event, tag: VSEventTag.global, route: nil, point: point)
        return ["ok": true, "action": "nudge", "point": [point.x, point.y]]
    }

    func capture(_ directory: String) throws -> [String: Any] {
        let done = try sendCommand(session, "capture all \(directory)", timeout: 10)
        let (lines, _) = logLines(session.logPath, from: 0)
        let captures = lines.filter {
            ($0["event"] as? String) == "capture" &&
            (($0["path"] as? String)?.hasPrefix(directory) ?? false)
        }
        return ["ok": true, "command": done, "captures": captures]
    }

    func command(_ line: String, timeout: Double = 10) throws -> [String: Any] {
        try sendCommand(session, line, timeout: timeout)
    }

    func routeObject(_ point: CGPoint) -> [String: Any] {
        var object: [String: Any] = ["point": [point.x, point.y]]
        if let route = route(point) {
            object["wid"] = route.wid
            object["pid"] = route.pid
            object["layer"] = route.layer
            object["app"] = NSRunningApplication(processIdentifier: route.pid)?.localizedName ?? "?"
        }
        if let command = try? sendCommand(session, "route \(Int(point.x)) \(Int(point.y))", timeout: 5),
           let result = command["result"] as? [String: Any] {
            object["model"] = result
        }
        return object
    }
}
