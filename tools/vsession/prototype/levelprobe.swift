// Does SLSSetWindowLevel change a window's WindowServer layer, and what does SLSGetWindowLevel report?
import AppKit
let sky = dlopen("/System/Library/PrivateFrameworks/SkyLight.framework/SkyLight", RTLD_NOW)
typealias MainCID = @convention(c) () -> Int32
typealias SetLevel = @convention(c) (Int32, UInt32, Int32) -> Int32
typealias GetLevel = @convention(c) (Int32, UInt32, UnsafeMutablePointer<Int32>) -> Int32
let cid = unsafeBitCast(dlsym(sky, "SLSMainConnectionID")!, to: MainCID.self)()
let setL = unsafeBitCast(dlsym(sky, "SLSSetWindowLevel")!, to: SetLevel.self)
let getL = unsafeBitCast(dlsym(sky, "SLSGetWindowLevel")!, to: GetLevel.self)
let app = NSApplication.shared; app.setActivationPolicy(.accessory)
let s = NSScreen.main!.visibleFrame
let w = NSPanel(contentRect: NSRect(x: s.minX + 20, y: s.minY + 20, width: 120, height: 60), styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
w.level = .init(rawValue: 27); w.orderFrontRegardless()
func layer() -> Int { ((CGWindowListCopyWindowInfo([.optionIncludingWindow], CGWindowID(w.windowNumber)) as! [[String: Any]]).first?[kCGWindowLayer as String] as? Int) ?? -999 }
func get() -> Int32 { var l: Int32 = 0; _ = getL(cid, UInt32(w.windowNumber), &l); return l }
let desktop = Int32(CGWindowLevelForKey(.desktopWindow))
DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
    print("LEVEL before appkit=\(w.level.rawValue) get=\(get()) layer=\(layer())")
    let r = setL(cid, UInt32(w.windowNumber), desktop - 1)
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
        print("LEVEL after set(\(desktop - 1)) err=\(r) appkit=\(w.level.rawValue) get=\(get()) layer=\(layer())")
        exit(0)
    }
}
app.run()
