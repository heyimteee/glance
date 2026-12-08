// Listen-only user-input detector for the away tier.
//
// HIDIdleTime is reset by our own synthetic events (vsession-scenario, the real-input gate),
// so it cannot tell "the user is away" from "the harness just posted". This tap counts only
// events that are not ours:
//   * our events carry eventSourceUserData tags (vsession local/global/raw and the real gate);
//   * our own pid is ignored;
//   * extra pids can be ignored with --ignore-pid.
// A tagged event is a no-op; an untagged event from another process is recorded with its
// eventSourceUnixProcessID. The scenario treats only pid 0 (hardware HID) as proof of the user and
// any pid != 0 process post as a harness violation.
import AppKit
import CoreGraphics
import Foundation

let harnessTags: Set<Int64> = [
    0x474C4E4C, // vsession local
    0x474C4E47, // vsession global
    0x474C4E52, // vsession raw
    0x474C4E48, // real-input gate HID posts
]

final class DetectorState {
    let lock = NSLock()
    var accepted: [(Date, CGPoint, CGEventType, pid_t)] = []
    let watchPath: String?
    let ignorePids: Set<pid_t>
    var tapPort: CFMachPort?

    init(watchPath: String?, ignorePids: Set<pid_t>) {
        self.watchPath = watchPath
        self.ignorePids = ignorePids
    }

    func handle(type: CGEventType, event: CGEvent) {
        switch type {
        case .mouseMoved, .leftMouseDown, .leftMouseUp, .rightMouseDown, .rightMouseUp,
             .leftMouseDragged, .rightMouseDragged, .otherMouseDown, .otherMouseUp,
             .otherMouseDragged, .scrollWheel, .keyDown, .keyUp, .flagsChanged:
            break
        default:
            return
        }
        let tag = event.getIntegerValueField(.eventSourceUserData)
        if harnessTags.contains(tag) { return }
        let pid = pid_t(event.getIntegerValueField(.eventSourceUnixProcessID))
        if pid == getpid() || ignorePids.contains(pid) { return }
        let item = (Date(), event.location, type, pid)
        lock.lock()
        accepted.append(item)
        lock.unlock()
        if let path = watchPath {
            let line = String(
                format: "{\"ts\":%.6f,\"x\":%.2f,\"y\":%.2f,\"type\":%d,\"pid\":%d}\n",
                item.0.timeIntervalSince1970, item.1.x, item.1.y, item.2.rawValue, item.3)
            if let handle = FileHandle(forWritingAtPath: path) {
                handle.seekToEndOfFile()
                handle.write(Data(line.utf8))
                try? handle.close()
            } else {
                FileManager.default.createFile(atPath: path, contents: Data(line.utf8))
            }
        }
    }

    func first() -> (Date, CGPoint, CGEventType, pid_t)? {
        lock.lock()
        let value = accepted.first
        lock.unlock()
        return value
    }
}

let args = CommandLine.arguments
var seconds = 0.0
var watchOut: String?
var ignorePids = Set<pid_t>()
var index = 1
while index < args.count {
    switch args[index] {
    case "--seconds":
        index += 1
        guard index < args.count, let value = Double(args[index]) else {
            fputs("usage: --seconds N | --watch-out PATH [--ignore-pid PID]\n", stderr)
            exit(64)
        }
        seconds = value
    case "--watch-out":
        index += 1
        guard index < args.count else { exit(64) }
        watchOut = args[index]
    case "--ignore-pid":
        index += 1
        guard index < args.count, let pid = Int32(args[index]) else { exit(64) }
        ignorePids.insert(pid_t(pid))
    default:
        fputs("unknown argument \(args[index])\n", stderr)
        exit(64)
    }
    index += 1
}
if seconds <= 0 && watchOut == nil {
    fputs("usage: --seconds N | --watch-out PATH [--ignore-pid PID]\n", stderr)
    exit(64)
}

let state = DetectorState(watchPath: watchOut, ignorePids: ignorePids)

let callback: CGEventTapCallBack = { proxy, type, event, refcon in
    guard let refcon else { return Unmanaged.passUnretained(event) }
    let state = Unmanaged<DetectorState>.fromOpaque(refcon).takeUnretainedValue()
    if type == .tapDisabledByTimeout || type == .tapDisabledByUserInput {
        if let port = state.tapPort { CGEvent.tapEnable(tap: port, enable: true) }
        return Unmanaged.passUnretained(event)
    }
    state.handle(type: type, event: event)
    return Unmanaged.passUnretained(event)
}

var mask: CGEventMask = 0
for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp, .rightMouseDown,
             .rightMouseUp, .leftMouseDragged, .rightMouseDragged, .otherMouseDown,
             .otherMouseUp, .otherMouseDragged, .scrollWheel, .keyDown, .keyUp,
             .flagsChanged] {
    mask |= CGEventMask(1) << CGEventMask(type.rawValue)
}
guard let tap = CGEvent.tapCreate(
    tap: .cgSessionEventTap,
    place: .headInsertEventTap,
    options: .listenOnly,
    eventsOfInterest: mask,
    callback: callback,
    userInfo: Unmanaged.passUnretained(state).toOpaque()
) else {
    fputs("user-input: cannot create listen-only session tap (Accessibility?)\n", stderr)
    exit(2)
}
state.tapPort = tap
let source = CFMachPortCreateRunLoopSource(kCFAllocatorDefault, tap, 0)
CFRunLoopAddSource(CFRunLoopGetCurrent(), source, .commonModes)
CGEvent.tapEnable(tap: tap, enable: true)

if let path = watchOut {
    print("WATCH path=\(path)")
    fflush(stdout)
    while true {
        RunLoop.current.run(until: Date().addingTimeInterval(0.5))
    }
}

let deadline = Date().addingTimeInterval(seconds)
while Date() < deadline {
    if let first = state.first() {
        print(String(format: "USER_INPUT pid=%d x=%.1f y=%.1f type=%d",
                     first.3, first.1.x, first.1.y, first.2.rawValue))
        exit(1)
    }
    RunLoop.current.run(until: Date().addingTimeInterval(0.05))
}
if let first = state.first() {
    print(String(format: "USER_INPUT pid=%d x=%.1f y=%.1f type=%d",
                 first.3, first.1.x, first.1.y, first.2.rawValue))
    exit(1)
}
print("QUIET seconds=\(Int(seconds))")
exit(0)
