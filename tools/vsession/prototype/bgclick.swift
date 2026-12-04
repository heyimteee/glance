// Background click v2 (cua-driver / Codex recipe): events built as NSEvents bound to the target window with a
// window-local location, converted to CGEvents with window-routing fields, posted per-pid.
//   bgclick <cg|sl> click <pid> <x> <y>    x,y = global top-left coords (AX/CGWindowList space)
//   bgclick <cg|sl> move  <pid> <x> <y>
// cg = public CGEventPostToPid; sl = SkyLight SLEventPostToPid (dlsym). No activation tricks (never touches any
// other process). Prints cursor before/after and the frontmost app before/after.
import AppKit
import ApplicationServices

let a = CommandLine.arguments
guard a.count == 6, let pid = pid_t(a[3]), let gx = Double(a[4]), let gy = Double(a[5]) else { print("usage"); exit(2) }
let transport = a[1], mode = a[2]
func cursor() -> CGPoint { CGEvent(source: nil)?.location ?? .zero }
func front() -> String { NSWorkspace.shared.frontmostApplication.map { "\($0.localizedName ?? "?")(\($0.processIdentifier))" } ?? "?" }
let cursorBefore = cursor(), frontBefore = front()

var win: (num: Int, rect: CGRect)?
if let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] {
    for w in list where (w[kCGWindowOwnerPID as String] as? Int32) == pid {
        let b = w[kCGWindowBounds as String] as! [String: Double]
        let r = CGRect(x: b["X"]!, y: b["Y"]!, width: b["Width"]!, height: b["Height"]!)
        if r.contains(CGPoint(x: gx, y: gy)) { win = (w[kCGWindowNumber as String] as! Int, r); break }
    }
}
guard let win else { print("BGCLICK no window of pid at point"); exit(1) }
// Window-local AppKit coords: origin bottom-left of the window frame.
let local = NSPoint(x: gx - win.rect.minX, y: win.rect.maxY - gy)
print("BGCLICK transport=\(transport) window=\(win.num) local=\(local)")

typealias SLPost = @convention(c) (pid_t, CGEvent) -> Void
var slPost: SLPost?
if transport == "sl", let h = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW),
   let s = dlsym(h, "SLEventPostToPid") { slPost = unsafeBitCast(s, to: SLPost.self) }
if transport == "sl" && slPost == nil { print("BGCLICK SLEventPostToPid unavailable"); exit(1) }

// Private: stamps the window-local point AppKit reads as locationInWindow (CG space: top-left of the window).
typealias SetWinLoc = @convention(c) (CGEvent, CGPoint) -> Void
var setWinLoc: SetWinLoc?
for lib in ["/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics", "/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight"] {
    if setWinLoc == nil, let h = dlopen(lib, RTLD_NOW), let s = dlsym(h, "CGEventSetWindowLocation") { setWinLoc = unsafeBitCast(s, to: SetWinLoc.self) }
}
print("BGCLICK setWindowLocation=\(setWinLoc != nil)")
let cgLocal = CGPoint(x: gx - win.rect.minX, y: gy - win.rect.minY)

func send(_ type: NSEvent.EventType, clicks: Int) {
    guard let ns = NSEvent.mouseEvent(with: type, location: local, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                      windowNumber: win.num, context: nil, eventNumber: 0, clickCount: clicks, pressure: type == .leftMouseDown ? 1 : 0),
          let cg = ns.cgEvent else { print("BGCLICK event build failed"); return }
    cg.location = CGPoint(x: gx, y: gy)
    cg.setIntegerValueField(.mouseEventWindowUnderMousePointer, value: Int64(win.num))
    cg.setIntegerValueField(.mouseEventWindowUnderMousePointerThatCanHandleThisEvent, value: Int64(win.num))
    setWinLoc?(cg, cgLocal)
    if let slPost { slPost(pid, cg) } else { cg.postToPid(pid) }
}
if mode == "click" {
    send(.mouseMoved, clicks: 0); usleep(30_000)
    send(.leftMouseDown, clicks: 1); usleep(50_000)
    send(.leftMouseUp, clicks: 1)
} else {
    for _ in 0..<12 { send(.mouseMoved, clicks: 0); usleep(16_000) }
}
usleep(300_000)
let cursorAfter = cursor(), frontAfter = front()
print("BGCLICK cursor_moved=\(cursorBefore != cursorAfter) front_before=\(frontBefore) front_after=\(frontAfter)")
