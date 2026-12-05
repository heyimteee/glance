// Which WindowServer tag bit is "ignores mouse events"? Toggle it on our own window and diff SLSGetWindowTags.
import AppKit
let sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
typealias MainCID = @convention(c) () -> Int32
typealias GetTags = @convention(c) (Int32, UInt32, UnsafeMutablePointer<UInt64>, Int32) -> Int32
let cid = unsafeBitCast(dlsym(sky, "SLSMainConnectionID")!, to: MainCID.self)()
guard let gt = dlsym(sky, "SLSGetWindowTags") else { print("TAGS no SLSGetWindowTags"); exit(1) }
let getTags = unsafeBitCast(gt, to: GetTags.self)
let app = NSApplication.shared; app.setActivationPolicy(.accessory)
let s = NSScreen.main!.visibleFrame
let w = NSPanel(contentRect: NSRect(x: s.minX + 20, y: s.minY + 20, width: 120, height: 60), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
w.isOpaque = false; w.backgroundColor = .clear; w.orderFrontRegardless()
func tags() -> UInt64 { var t: [UInt64] = [0, 0]; _ = getTags(cid, UInt32(w.windowNumber), &t, 64); return t[0] }
var a: UInt64 = 0, b: UInt64 = 0
DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { w.ignoresMouseEvents = false }
DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { a = tags(); w.ignoresMouseEvents = true }
DispatchQueue.main.asyncAfter(deadline: .now() + 1.1) { b = tags(); w.ignoresMouseEvents = false }
DispatchQueue.main.asyncAfter(deadline: .now() + 1.4) {
    let c = tags()
    print(String(format: "TAGS notIgnoring=0x%llx ignoring=0x%llx back=0x%llx diff=0x%llx", a, b, c, a ^ b)); exit(0)
}
app.run()
