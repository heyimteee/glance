import CoreGraphics
let pid = Int32(CommandLine.arguments[1])!
for w in (CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as! [[String: Any]]) where (w[kCGWindowOwnerPID as String] as? Int32) == pid {
  let b = w[kCGWindowBounds as String] as! [String: Double]
  print("WIN id=\(w[kCGWindowNumber as String]!) layer=\(w[kCGWindowLayer as String]!) x=\(Int(b["X"]!)) y=\(Int(b["Y"]!)) w=\(Int(b["Width"]!)) h=\(Int(b["Height"]!)) alpha=\(w[kCGWindowAlpha as String]!)")
}
