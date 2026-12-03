// AX probe replicating @e2e-dev/desktop's non-physical paths (no cursor, no HID events):
//   dump   <pid>                 — walk every window's AX tree: role/subrole/title/desc/id/value/frame/actions
//   press  <pid> <needle>        — find the first element whose name contains <needle>; AXPress it (e2e tap())
//   hit    <pid> <needle>        — AXUIElementCopyElementAtPosition at that element's centre (e2e's
//                                   physical pre-click aim check) and print the chain up to the window
// Names are computed like e2e: AXTitle, AXDescription, AXValue, AXTitleUIElement's AXValue/AXTitle.
import ApplicationServices
import Foundation

func attr(_ e: AXUIElement, _ name: String) -> CFTypeRef? {
    var v: CFTypeRef?
    return AXUIElementCopyAttributeValue(e, name as CFString, &v) == .success ? v : nil
}
func str(_ e: AXUIElement, _ name: String) -> String? {
    guard let v = attr(e, name) else { return nil }
    if let s = v as? String { return s }
    if let n = v as? NSNumber { return n.stringValue }
    return nil
}
func children(_ e: AXUIElement) -> [AXUIElement] { (attr(e, "AXChildren") as? [AXUIElement]) ?? [] }
func frame(_ e: AXUIElement) -> CGRect? {
    guard let p = attr(e, "AXPosition"), let s = attr(e, "AXSize") else { return nil }
    var pt = CGPoint.zero, sz = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &pt); AXValueGetValue(s as! AXValue, .cgSize, &sz)
    return CGRect(origin: pt, size: sz)
}
func actions(_ e: AXUIElement) -> [String] {
    var names: CFArray?
    return AXUIElementCopyActionNames(e, &names) == .success ? (names as? [String]) ?? [] : []
}
func label(_ e: AXUIElement) -> String {
    var parts: [String] = []
    for key in ["AXTitle", "AXDescription"] { if let s = str(e, key), !s.isEmpty { parts.append(s) } }
    if let t = attr(e, "AXTitleUIElement") {
        let te = t as! AXUIElement
        if let s = str(te, "AXValue") ?? str(te, "AXTitle"), !s.isEmpty { parts.append("titleUI=" + s) }
    }
    return parts.joined(separator: " | ")
}
func describe(_ e: AXUIElement) -> String {
    let f = frame(e).map { String(format: "[%.0f,%.0f %.0fx%.0f]", $0.minX, $0.minY, $0.width, $0.height) } ?? "[?]"
    return "\(str(e, "AXRole") ?? "?")/\(str(e, "AXSubrole") ?? "-") name='\(label(e))' id='\(str(e, "AXIdentifier") ?? "")' value='\(str(e, "AXValue") ?? "")' \(f) actions=\(actions(e))"
}
func walk(_ e: AXUIElement, _ depth: Int, _ visit: (AXUIElement, Int) -> Bool) -> Bool {
    if visit(e, depth) { return true }
    for c in children(e) { if walk(c, depth + 1, visit) { return true } }
    return false
}
let args = CommandLine.arguments
guard args.count >= 3, let pid = pid_t(args[2]) else { print("usage: dump|press|hit <pid> [needle]"); exit(2) }
let app = AXUIElementCreateApplication(pid)
let windows = (attr(app, "AXWindows") as? [AXUIElement]) ?? []
print("AXPROBE windows=\(windows.count)")
func find(_ needle: String) -> AXUIElement? {
    var found: AXUIElement?
    for w in windows {
        _ = walk(w, 0) { e, _ in
            let name = label(e) + " " + (str(e, "AXIdentifier") ?? "")
            if name.localizedCaseInsensitiveContains(needle) && !actions(e).isEmpty { found = e; return true }
            return false
        }
        if found != nil { break }
    }
    return found
}
switch args[1] {
case "dump":
    var total = 0, actionable = 0, unnamedActionable = 0
    for w in windows {
        _ = walk(w, 0) { e, d in
            total += 1
            let acts = actions(e).filter { $0 != "AXShowMenu" && $0 != "AXScrollToVisible" }
            if !acts.isEmpty { actionable += 1; if label(e).isEmpty && (str(e, "AXIdentifier") ?? "").isEmpty { unnamedActionable += 1 } }
            print(String(repeating: "  ", count: min(d, 30)) + describe(e))
            return false
        }
    }
    print("AXPROBE_SUMMARY total=\(total) actionable=\(actionable) unnamed_actionable=\(unnamedActionable)")
case "press":
    guard args.count >= 4, let e = find(args[3]) else { print("AXPROBE_PRESS notfound"); exit(1) }
    print("AXPROBE_TARGET " + describe(e))
    let before = str(e, "AXValue") ?? ""
    let r = AXUIElementPerformAction(e, "AXPress" as CFString)
    usleep(400_000)
    print("AXPROBE_PRESS result=\(r.rawValue) value_before='\(before)' value_after='\(str(e, "AXValue") ?? "")'")
case "hit":
    guard args.count >= 4, let e = find(args[3]), let f = frame(e) else { print("AXPROBE_HIT notfound"); exit(1) }
    print("AXPROBE_TARGET " + describe(e))
    var hit: AXUIElement?
    let r = AXUIElementCopyElementAtPosition(app, Float(f.midX), Float(f.midY), &hit)
    print("AXPROBE_HIT result=\(r.rawValue) at=(\(f.midX),\(f.midY))")
    var cur = hit; var i = 0
    while let c = cur, i < 40 {
        print("  hit[\(i)] " + describe(c) + (CFEqual(c, e) ? "  <== TARGET" : ""))
        cur = attr(c, "AXParent").map { $0 as! AXUIElement }; i += 1
    }
case "extras":
    guard let bar = attr(app, "AXExtrasMenuBar") else { print("AXPROBE_EXTRAS none"); exit(1) }
    _ = walk(bar as! AXUIElement, 0) { e, d in print(String(repeating: "  ", count: d) + describe(e)); return false }
case "pressextra":
    guard let bar = attr(app, "AXExtrasMenuBar") else { print("AXPROBE_EXTRAS none"); exit(1) }
    let items = children(bar as! AXUIElement)
    guard let item = items.first else { print("AXPROBE_EXTRAS empty"); exit(1) }
    let r = AXUIElementPerformAction(item, "AXPress" as CFString)
    print("AXPROBE_PRESSEXTRA result=\(r.rawValue) item=" + describe(item))
case "menu":
    // the open menu (if any) as seen from the app: AXMenu children of the extras item
    guard let bar = attr(app, "AXExtrasMenuBar"), let item = children(bar as! AXUIElement).first else { print("AXPROBE_MENU none"); exit(1) }
    _ = walk(item, 0) { e, d in print(String(repeating: "  ", count: d) + describe(e)); return false }
case "pressmenu":
    guard args.count >= 4, let bar = attr(app, "AXExtrasMenuBar"), let item = children(bar as! AXUIElement).first else { print("AXPROBE_MENU none"); exit(1) }
    var found: AXUIElement?
    _ = walk(item, 0) { e, _ in if (str(e, "AXRole") == "AXMenuItem") && label(e).localizedCaseInsensitiveContains(args[3]) { found = e; return true }; return false }
    guard let f = found else { print("AXPROBE_MENU item notfound"); exit(1) }
    print("AXPROBE_PRESSMENU result=\(AXUIElementPerformAction(f, "AXPress" as CFString).rawValue) " + describe(f))
case "cancelmenu":
    guard let bar = attr(app, "AXExtrasMenuBar"), let item = children(bar as! AXUIElement).first else { print("AXPROBE_MENU none"); exit(1) }
    var menu: AXUIElement?
    _ = walk(item, 0) { e, _ in if str(e, "AXRole") == "AXMenu" { menu = e; return true }; return false }
    print("AXPROBE_CANCEL result=\(menu.map { AXUIElementPerformAction($0, "AXCancel" as CFString).rawValue } ?? -1)")
default: print("unknown mode"); exit(2)
}
