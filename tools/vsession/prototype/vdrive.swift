// Virtual-input driver for a Glance test build running with vpointer.dylib. Never moves the real cursor, never
// posts to any other process.
//   vdrive route <x> <y>                         where WindowServer would send a real event at x,y (top-left coords)
//   vdrive move|down|up|click <pid> <x> <y> [steps]   (move interpolates from the last point in /tmp/vdrive.<pid>)
// Routing: SLSFindWindowAndOwner (WindowServer's own hit test: z-order across ALL apps, ignoresMouseEvents, shape).
// Owner == pid → tag LOCAL, stamp window number + window-local point; else → tag GLOBAL (vpointer feeds the app's
// global monitors, as macOS does when the cursor is over another app).
import AppKit

typealias MainCID = @convention(c) () -> Int32
typealias FindWin = @convention(c) (Int32, Int32, Int32, Int32, UnsafeMutablePointer<CGPoint>, UnsafeMutablePointer<CGPoint>, UnsafeMutablePointer<UInt32>, UnsafeMutablePointer<Int32>) -> Int32
typealias ConnPID = @convention(c) (Int32, UnsafeMutablePointer<pid_t>) -> Int32
typealias SetWinLoc = @convention(c) (CGEvent, CGPoint) -> Void
let sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
func sym<T>(_ n: String, _ t: T.Type) -> T? { dlsym(sky, n).map { unsafeBitCast($0, to: t) } }
guard let mainCID = sym("SLSMainConnectionID", MainCID.self), let findWin = sym("SLSFindWindowAndOwner", FindWin.self),
      let connPID = sym("SLSConnectionGetPID", ConnPID.self) else { print("VDRIVE skylight symbols missing"); exit(3) }
let setWinLoc: SetWinLoc? = sym("CGEventSetWindowLocation", SetWinLoc.self)
    ?? dlsym(dlopen("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics", RTLD_NOW), "CGEventSetWindowLocation").map { unsafeBitCast($0, to: SetWinLoc.self) }

struct Route { let wid: UInt32; let pid: pid_t; let local: CGPoint }
func route(_ p: CGPoint) -> Route {
    var sp = p, wp = CGPoint.zero, wid: UInt32 = 0, owner: Int32 = 0, opid: pid_t = 0
    _ = findWin(mainCID(), 0, 1, 0, &sp, &wp, &wid, &owner)
    _ = connPID(owner, &opid)
    // SLSFindWindowAndOwner's second point is not window-local (measured: it echoes the screen point), so the
    // window-local point is computed from the window's own frame (CGWindowList, top-left global).
    var local = wp
    if let info = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(wid)) as? [[String: Any]],
       let b = info.first?[kCGWindowBounds as String] as? [String: Double] {
        local = CGPoint(x: p.x - b["X"]!, y: p.y - b["Y"]!)
    }
    return Route(wid: wid, pid: opid, local: local)
}
func appName(_ pid: pid_t) -> String { NSRunningApplication(processIdentifier: pid)?.localizedName ?? "pid\(pid)" }

let a = CommandLine.arguments
if a.count == 4, a[1] == "route", let x = Double(a[2]), let y = Double(a[3]) {
    let r = route(CGPoint(x: x, y: y)); print("VDRIVE route wid=\(r.wid) owner=\(appName(r.pid))(\(r.pid)) local=\(r.local)"); exit(0)
}
if a.count >= 4, a[1] == "key", let kpid = pid_t(a[2]), let code = UInt16(a[3]) {
    // vdrive key <pid> <virtualKeyCode> [shift]: tagged key down/up posted to the test build only.
    let flags: CGEventFlags = a.count >= 5 && a[4] == "shift" ? .maskShift : []
    for down in [true, false] {
        guard let e = CGEvent(keyboardEventSource: CGEventSource(stateID: .privateState), virtualKey: code, keyDown: down) else { exit(1) }
        e.flags = flags
        e.setIntegerValueField(.eventSourceUserData, value: 0x474C4E4C)
        e.postToPid(kpid); usleep(30_000)
    }
    usleep(200_000)
    print("VDRIVE key code=\(code) flags=\(flags.rawValue) front=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "?")"); exit(0)
}
guard a.count >= 5, let pid = pid_t(a[2]), let x = Double(a[3]), let y = Double(a[4]) else { print("usage"); exit(2) }
let steps = a.count >= 6 ? Int(a[5]) ?? 1 : 1
let mode = a[1]
func cursor() -> CGPoint { CGEvent(source: nil)?.location ?? .zero }
let realBefore = cursor()
let state = "/tmp/vdrive.\(pid)"
let last = (try? String(contentsOfFile: state, encoding: .utf8)).flatMap { s -> CGPoint? in
    let p = s.split(separator: " ").compactMap { Double($0) }; return p.count == 2 ? CGPoint(x: p[0], y: p[1]) : nil } ?? CGPoint(x: x, y: y)
let target = CGPoint(x: x, y: y)
var locals = 0, globals = 0
let rawMode = ProcessInfo.processInfo.environment["VDRIVE_RAW"] != nil
func post(_ type: CGEventType, at p: CGPoint, clicks: Int64) {
    if rawMode {
        // RAW: screen point only; the test build routes in-process (works with hidden windows).
        guard let e = CGEvent(mouseEventSource: CGEventSource(stateID: .privateState), mouseType: type, mouseCursorPosition: p, mouseButton: .left) else { return }
        e.setIntegerValueField(.mouseEventClickState, value: clicks)
        e.setIntegerValueField(.eventSourceUserData, value: 0x474C4E52)
        e.postToPid(pid); locals += 1
        return
    }
    let r = route(p)
    var built: CGEvent?
    if r.pid == pid, let info = CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(r.wid)) as? [[String: Any]],
       let b = info.first?[kCGWindowBounds as String] as? [String: Double] {
        // Proven construction (bgclick): an NSEvent bound to the window, AppKit window coords (bottom-left origin).
        let nsType: NSEvent.EventType = type == .leftMouseDown ? .leftMouseDown : type == .leftMouseUp ? .leftMouseUp : .mouseMoved
        let local = NSPoint(x: p.x - b["X"]!, y: b["Height"]! - (p.y - b["Y"]!))
        built = NSEvent.mouseEvent(with: nsType, location: local, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                   windowNumber: Int(r.wid), context: nil, eventNumber: 0, clickCount: Int(clicks),
                                   pressure: nsType == .leftMouseDown ? 1 : 0)?.cgEvent
        built?.location = p
    }
    guard let e = built ?? CGEvent(mouseEventSource: CGEventSource(stateID: .privateState), mouseType: type, mouseCursorPosition: p, mouseButton: .left) else { return }
    e.setIntegerValueField(.mouseEventClickState, value: clicks)
    if r.pid == pid {
        e.setIntegerValueField(.eventSourceUserData, value: 0x474C4E4C)
        e.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(r.wid))
        e.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(r.wid))
        setWinLoc?(e, r.local)
        locals += 1
    } else {
        e.setIntegerValueField(.eventSourceUserData, value: 0x474C4E47)
        globals += 1
    }
    e.postToPid(pid)
}
let downType: CGEventType = mode == "up" ? .leftMouseUp : .leftMouseDown
if mode == "move" || mode == "click" {
    let n = max(steps, 1)
    for i in 1...n {
        let t = Double(i) / Double(n)
        post(.mouseMoved, at: CGPoint(x: last.x + (target.x - last.x) * t, y: last.y + (target.y - last.y) * t), clicks: 0)
        usleep(16_000)
    }
}
if mode == "down" || mode == "click" { post(.leftMouseDown, at: target, clicks: 1); usleep(60_000) }
if mode == "up" || mode == "click" { post(.leftMouseUp, at: target, clicks: 1) }
try? "\(x) \(y)".write(toFile: state, atomically: true, encoding: .utf8)
usleep(200_000)
let r = route(target)
print("VDRIVE \(mode) to=\(Int(x)),\(Int(y)) local=\(locals) global=\(globals) route_at_target=\(appName(r.pid)) real_cursor_moved=\(realBefore != cursor()) front=\(NSWorkspace.shared.frontmostApplication?.localizedName ?? "?")")
