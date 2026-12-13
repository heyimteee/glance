// Who has focus, from the system's point of view (read-only): frontmost app (LaunchServices/WindowServer) and the
// keyboard-focused application (AX system-wide), which is where real keystrokes go.
import AppKit
import ApplicationServices
func axFocusedApp() -> String {
    // Untrusted (no Accessibility grant): the AX call would raise a privacy prompt that steals
    // the front app. AXIsProcessTrusted() never prompts.
    guard AXIsProcessTrusted() else { return "untrusted" }
    let sys = AXUIElementCreateSystemWide()
    var v: CFTypeRef?
    guard AXUIElementCopyAttributeValue(sys, kAXFocusedApplicationAttribute as CFString, &v) == .success else { return "?" }
    var pid: pid_t = 0
    AXUIElementGetPid(v as! AXUIElement, &pid)
    return "\(NSRunningApplication(processIdentifier: pid)?.localizedName ?? "?")(\(pid))"
}
let front = NSWorkspace.shared.frontmostApplication.map { "\($0.localizedName ?? "?")(\($0.processIdentifier))" } ?? "?"
print("FOCUS front=\(front) keyboard=\(axFocusedApp())")
