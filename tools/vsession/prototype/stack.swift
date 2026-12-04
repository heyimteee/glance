import CoreGraphics
let desktop = CGWindowLevelForKey(.desktopWindow), backstop = CGWindowLevelForKey(.backstopMenu), desktopIcon = CGWindowLevelForKey(.desktopIconWindow)
print("LEVELS desktop=\(desktop) desktopIcon=\(desktopIcon) backstop=\(backstop) min=\(CGWindowLevelForKey(.minimumWindow))")
for w in (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]) {
  let layer = w[kCGWindowLayer as String] as! Int
  if layer < 0 { let b = w[kCGWindowBounds as String] as! [String: Double]
    print("BG owner=\(w[kCGWindowOwnerName as String] ?? "?") name=\(w[kCGWindowName as String] ?? "-") layer=\(layer) bounds=\(Int(b["X"]!)),\(Int(b["Y"]!)) \(Int(b["Width"]!))x\(Int(b["Height"]!)) alpha=\(w[kCGWindowAlpha as String]!)") }
}
