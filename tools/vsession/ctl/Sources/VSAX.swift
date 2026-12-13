import Foundation
import ApplicationServices
import AppKit

func axAttribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}

func axString(_ element: AXUIElement, _ name: String) -> String? {
    guard let value = axAttribute(element, name) else { return nil }
    if let string = value as? String { return string }
    if let number = value as? NSNumber { return number.stringValue }
    return nil
}

func axChildren(_ element: AXUIElement) -> [AXUIElement] {
    if let children = axAttribute(element, "AXChildren") as? [AXUIElement], !children.isEmpty {
        return children
    }
    return (axAttribute(element, "AXChildrenInNavigationOrder") as? [AXUIElement]) ?? []
}

func axFrame(_ element: AXUIElement) -> CGRect? {
    guard let position = axAttribute(element, "AXPosition"),
          let size = axAttribute(element, "AXSize") else { return nil }
    var point = CGPoint.zero
    var dimensions = CGSize.zero
    guard AXValueGetValue(position as! AXValue, .cgPoint, &point),
          AXValueGetValue(size as! AXValue, .cgSize, &dimensions) else { return nil }
    return CGRect(origin: point, size: dimensions)
}

func axActions(_ element: AXUIElement) -> [String] {
    var names: CFArray?
    guard AXUIElementCopyActionNames(element, &names) == .success else { return [] }
    return (names as? [String]) ?? []
}

func axLabel(_ element: AXUIElement) -> String {
    var parts: [String] = []
    for key in ["AXTitle", "AXDescription"] {
        if let value = axString(element, key), !value.isEmpty { parts.append(value) }
    }
    if let raw = axAttribute(element, "AXTitleUIElement") {
        let title = raw as! AXUIElement
        if let value = axString(title, "AXValue") ?? axString(title, "AXTitle"), !value.isEmpty {
            parts.append("titleUI=" + value)
        }
    }
    return parts.joined(separator: " | ")
}

func axDescribe(_ element: AXUIElement) -> [String: Any] {
    var object: [String: Any] = [
        "role": axString(element, "AXRole") ?? "?",
        "subrole": axString(element, "AXSubrole") ?? "-",
        "name": axLabel(element),
        "identifier": axString(element, "AXIdentifier") ?? "",
        "value": axString(element, "AXValue") ?? "",
        "actions": axActions(element),
    ]
    if let frame = axFrame(element) {
        object["frame"] = [frame.minX, frame.minY, frame.width, frame.height]
    }
    return object
}

func axWalk(_ element: AXUIElement, depth: Int = 0, _ visit: (AXUIElement, Int) -> Bool) -> Bool {
    if visit(element, depth) { return true }
    for child in axChildren(element) where axWalk(child, depth: depth + 1, visit) { return true }
    return false
}

func axApplication(_ pid: Int32) -> AXUIElement { AXUIElementCreateApplication(pid) }

func axWindows(_ pid: Int32) -> [AXUIElement] {
    (axAttribute(axApplication(pid), "AXWindows") as? [AXUIElement]) ?? []
}

func axFind(_ pid: Int32, needle: String, actionableOnly: Bool = true) -> AXUIElement? {
    var found: AXUIElement?
    for window in axWindows(pid) {
        _ = axWalk(window) { element, _ in
            let name = axLabel(element) + " " + (axString(element, "AXIdentifier") ?? "")
            if name.localizedCaseInsensitiveContains(needle) &&
                (!actionableOnly || !axActions(element).isEmpty) {
                found = element
                return true
            }
            return false
        }
        if found != nil { break }
    }
    return found
}

func axHitTest(_ pid: Int32, point: CGPoint) -> [String: Any] {
    let app = axApplication(pid)
    var hit: AXUIElement?
    let result = AXUIElementCopyElementAtPosition(app, Float(point.x), Float(point.y), &hit)
    var chain: [[String: Any]] = []
    var current = hit
    var depth = 0
    while let element = current, depth < 40 {
        chain.append(axDescribe(element))
        current = axAttribute(element, "AXParent").map { $0 as! AXUIElement }
        depth += 1
    }
    return ["result": result.rawValue, "at": [point.x, point.y], "chain": chain]
}

func axFocused(_ pid: Int32) -> [String: Any] {
    let app = axApplication(pid)
    var object: [String: Any] = [:]
    for key in ["AXFocusedWindow", "AXMainWindow", "AXFocusedUIElement"] {
        if let raw = axAttribute(app, key) {
            object[key] = axDescribe(raw as! AXUIElement)
        } else {
            object[key] = NSNull()
        }
    }
    if let window = axAttribute(app, "AXFocusedWindow") {
        let described = axDescribe(window as! AXUIElement)
        object["focused_window_number"] = described["value"] ?? NSNull()
    }
    return object
}

func axSystemFocusedApplication() -> String {
    // Without an Accessibility grant (a Stage test account) the AX call below raises a system
    // privacy prompt that becomes the front app and disturbs the very focus being observed.
    // AXIsProcessTrusted() never prompts.
    guard AXIsProcessTrusted() else { return "untrusted" }
    let system = AXUIElementCreateSystemWide()
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(system, kAXFocusedApplicationAttribute as CFString, &value) == .success,
          let element = value else { return "?" }
    var pid: pid_t = 0
    AXUIElementGetPid(element as! AXUIElement, &pid)
    return "\(NSRunningApplication(processIdentifier: pid)?.localizedName ?? "?")(\(pid))"
}

func axExtrasMenuBar(_ pid: Int32) -> AXUIElement? {
    axAttribute(axApplication(pid), "AXExtrasMenuBar").map { $0 as! AXUIElement }
}

func axExtrasItem(_ pid: Int32) -> AXUIElement? {
    guard let bar = axExtrasMenuBar(pid) else { return nil }
    return axChildren(bar).first
}

func axPressExtras(_ pid: Int32) -> [String: Any] {
    guard let item = axExtrasItem(pid) else { return ["ok": false, "error": "no extras item"] }
    let result = AXUIElementPerformAction(item, "AXPress" as CFString)
    return ["ok": result == .success, "result": result.rawValue, "item": axDescribe(item)]
}

func axPressMenuItem(_ pid: Int32, item needle: String) -> [String: Any] {
    guard let item = axExtrasItem(pid) else { return ["ok": false, "error": "no extras item"] }
    var found: AXUIElement?
    _ = axWalk(item) { element, _ in
        if (axString(element, "AXRole") == "AXMenuItem") &&
            axLabel(element).localizedCaseInsensitiveContains(needle) {
            found = element
            return true
        }
        return false
    }
    guard let menuItem = found else { return ["ok": false, "error": "menu item not found: \(needle)"] }
    let result = AXUIElementPerformAction(menuItem, "AXPress" as CFString)
    return ["ok": result == .success, "result": result.rawValue, "item": axDescribe(menuItem)]
}

func axPress(_ pid: Int32, needle: String) -> [String: Any] {
    guard let element = axFind(pid, needle: needle) else {
        return ["ok": false, "error": "element not found: \(needle)"]
    }
    let before = axString(element, "AXValue") ?? ""
    let result = AXUIElementPerformAction(element, "AXPress" as CFString)
    Thread.sleep(forTimeInterval: 0.4)
    return ["ok": result == .success, "result": result.rawValue, "before": before,
            "after": axString(element, "AXValue") ?? "", "element": axDescribe(element)]
}
