// Read-only snapshot of every on-screen window (owner, number, bounds) + display arrangement, sorted, for diffing.
import AppKit
var lines: [String] = []
for d in NSScreen.screens {
    let id = d.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? UInt32 ?? 0
    lines.append("DISPLAY id=\(id) frame=\(d.frame) name=\(d.localizedName)")
}
for w in (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]]) ?? [] {
    let owner = w[kCGWindowOwnerName as String] as? String ?? "?"
    let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
    lines.append("WINDOW owner=\(owner) id=\(w[kCGWindowNumber as String]!) layer=\(w[kCGWindowLayer as String]!) bounds=\(Int(b["X"] ?? 0)),\(Int(b["Y"] ?? 0)) \(Int(b["Width"] ?? 0))x\(Int(b["Height"] ?? 0))")
}
print(lines.sorted().joined(separator: "\n"))
