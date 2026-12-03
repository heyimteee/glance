// When does AppKit call -updateTrackingAreas? A window (shown without activation, cursor untouched) holds a
// table whose row views install tracking areas in updateTrackingAreas (exactly Glance's SidebarRow pattern) and a
// plain view that does the same. We log every call and the area counts after 2 s — with no mouse activity at all.
import AppKit
final class Row: NSTableRowView {
    static var calls = 0
    override func updateTrackingAreas() {
        super.updateTrackingAreas(); Row.calls += 1
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeInActiveApp, .inVisibleRect], owner: self, userInfo: nil))
    }
}
final class Plain: NSView {
    static var calls = 0
    override func updateTrackingAreas() {
        super.updateTrackingAreas(); Plain.calls += 1
        trackingAreas.forEach(removeTrackingArea)
        addTrackingArea(NSTrackingArea(rect: bounds, options: [.mouseEnteredAndExited, .activeAlways], owner: self, userInfo: nil))
    }
}
final class DS: NSObject, NSTableViewDataSource, NSTableViewDelegate {
    func numberOfRows(in t: NSTableView) -> Int { 3 }
    func tableView(_ t: NSTableView, rowViewForRow r: Int) -> NSTableRowView? { Row() }
    func tableView(_ t: NSTableView, viewFor c: NSTableColumn?, row r: Int) -> NSView? { NSTextField(labelWithString: "row \(r)") }
}
let app = NSApplication.shared; app.setActivationPolicy(.accessory)
let s = NSScreen.main!.visibleFrame
let w = NSWindow(contentRect: NSRect(x: s.minX + 20, y: s.minY + 20, width: 300, height: 200), styleMask: [.titled], backing: .buffered, defer: false)
let ds = DS(); let table = NSTableView(); table.addTableColumn(NSTableColumn(identifier: .init("c")))
table.dataSource = ds; table.delegate = ds; table.headerView = nil
let scroll = NSScrollView(frame: NSRect(x: 0, y: 60, width: 300, height: 140)); scroll.documentView = table
table.frame = scroll.bounds
w.contentView!.addSubview(scroll)
w.contentView!.addSubview(Plain(frame: NSRect(x: 10, y: 10, width: 100, height: 40)))
w.orderFrontRegardless()
func count(_ v: NSView, _ cls: AnyClass) -> Int { (v.isKind(of: cls) ? v.trackingAreas.count : 0) + v.subviews.reduce(0) { $0 + count($1, cls) } }
func report(_ tag: String) {
    print("TRACKPROBE \(tag) row_calls=\(Row.calls) row_areas=\(count(w.contentView!, Row.self)) plain_calls=\(Plain.calls) plain_areas=\(count(w.contentView!, Plain.self))")
}
let variant = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "none"
DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) {
    report("before")
    switch variant {
    case "activate-rects": w.perform(NSSelectorFromString("_activateTrackingRectsForApplicationActivation"))
    case "set-dirty": w.perform(NSSelectorFromString("_setTrackingAreasDirty"))
    case "view-update": w.contentView!.superview!.perform(NSSelectorFromString("_updateTrackingAreas"))
    case "dirty+display": w.perform(NSSelectorFromString("_setTrackingAreasDirty")); w.contentView!.needsDisplay = true
    case "resize": w.setContentSize(NSSize(width: 320, height: 210))
    case "root-change": w.contentView!.superview!.perform(NSSelectorFromString("_trackingAreaRootDidChange"))
    case "recursive-reset": w.perform(NSSelectorFromString("_recursiveResetTrackingAreasToPending")); w.perform(NSSelectorFromString("_setTrackingRects"))
    case "set-rects": w.perform(NSSelectorFromString("_setTrackingRects"))
    case "enable-cursor": w.enableCursorRects(); w.invalidateCursorRects(for: w.contentView!)
    case "view-dirty-update":
        func walk(_ v: NSView) { v.perform(NSSelectorFromString("_setTrackingAreasDirty:"), with: NSNumber(value: true)); v.subviews.forEach(walk) }
        let root = w.contentView!.superview!; walk(root)
        print("TRACKPROBE dirty=\(root.perform(NSSelectorFromString("_trackingAreasDirty")) != nil)")
        root.perform(NSSelectorFromString("_updateTrackingAreas"))
    case "view-dirty-update-all":
        func walk2(_ v: NSView) { v.perform(NSSelectorFromString("_setTrackingAreasDirty:"), with: NSNumber(value: true)); v.perform(NSSelectorFromString("_updateTrackingAreas")); v.subviews.forEach(walk2) }
        walk2(w.contentView!.superview!)
    default: break
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { report("after-\(variant)"); exit(0) }
}
app.run()
