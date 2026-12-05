// Control app for the background-click experiment: one plain NSWindow and one non-activating NSPanel (like Glance
// Settings), each with a standard NSButton checkbox. Every action and every mouse event the app receives is logged
// to stdout, so we can tell "never arrived" from "arrived but not dispatched".
import AppKit

final class Target: NSObject {
    @objc func toggled(_ sender: NSButton) { print("ACTION \(sender.identifier?.rawValue ?? "?") state=\(sender.state.rawValue)"); fflush(stdout) }
}
let app = NSApplication.shared
app.setActivationPolicy(.accessory)
let target = Target()
let screen = NSScreen.main!.visibleFrame
func make(_ panel: Bool, _ x: CGFloat) -> NSWindow {
    let rect = NSRect(x: screen.minX + x, y: screen.minY + 20, width: 260, height: 120)
    let w: NSWindow = panel
        ? NSPanel(contentRect: rect, styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
        : NSWindow(contentRect: rect, styleMask: [.titled], backing: .buffered, defer: false)
    w.title = panel ? "ctrl-panel" : "ctrl-window"
    let b = NSButton(checkboxWithTitle: panel ? "panel-check" : "window-check", target: target, action: #selector(Target.toggled(_:)))
    b.identifier = NSUserInterfaceItemIdentifier(panel ? "panel-check" : "window-check")
    b.frame = NSRect(x: 40, y: 40, width: 180, height: 24)
    w.contentView!.addSubview(b)
    w.orderFrontRegardless()
    return w
}
final class HoverView: NSView {
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self, userInfo: nil))
    }
    override func mouseEntered(with e: NSEvent) { print("HOVER entered mouseLocation=\(NSEvent.mouseLocation)"); fflush(stdout) }
    override func mouseExited(with e: NSEvent) { print("HOVER exited"); fflush(stdout) }
}
let win = make(false, 20), panel = make(true, 300)
let hover = HoverView(frame: NSRect(x: 150, y: 5, width: 100, height: 30))
hover.wantsLayer = true; hover.layer?.backgroundColor = NSColor.systemYellow.cgColor
panel.contentView!.addSubview(hover)
NSEvent.addLocalMonitorForEvents(matching: [.leftMouseDown, .leftMouseUp, .mouseMoved]) { e in
    print("EVENT \(e.type.rawValue) window=\(e.windowNumber) loc=\(e.locationInWindow)"); fflush(stdout); return e
}
if let a = ProcessInfo.processInfo.environment["CTRL_ALPHA"], let v = Double(a) { win.alphaValue = v; panel.alphaValue = v }
Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { _ in
    print("OCCLUSION window=\(win.occlusionState.contains(.visible)) panel=\(panel.occlusionState.contains(.visible)) alpha=\(win.alphaValue)"); fflush(stdout) }
let hr = panel.convertToScreen(hover.convert(hover.bounds, to: nil))
let primaryH = NSScreen.screens[0].frame.height
print("READY window=\(win.windowNumber) panel=\(panel.windowNumber) hover_topleft=\(Int(hr.midX)),\(Int(primaryH - hr.midY)) outside=\(Int(hr.minX - 60)),\(Int(primaryH - hr.midY))"); fflush(stdout)
DispatchQueue.main.asyncAfter(deadline: .now() + 40) { exit(0) }
app.run()
