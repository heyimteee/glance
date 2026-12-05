// Fixture for the user-input detector: one tagged move (ours) and/or one untagged move (user).
import CoreGraphics
import Foundation

let args = CommandLine.arguments
let tagged = args.contains("--tagged")
let untagged = args.contains("--untagged")
let tag: Int64 = 0x474C4E48
let original = CGEvent(source: nil)?.location

func post(_ value: Int64, _ x: Double, _ y: Double) {
    let source = CGEventSource(stateID: .hidSystemState)
    guard let event = CGEvent(mouseEventSource: source, mouseType: .mouseMoved,
                              mouseCursorPosition: CGPoint(x: x, y: y),
                              mouseButton: .left) else { return }
    event.setIntegerValueField(.eventSourceUserData, value: value)
    event.post(tap: .cghidEventTap)
    usleep(150_000)
}

if tagged { post(tag, 900, 600) }
if untagged { post(0, 901, 601) }
if let original { CGWarpMouseCursorPosition(original) }
