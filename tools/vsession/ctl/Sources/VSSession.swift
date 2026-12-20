import Foundation
import Darwin
import AppKit

func appIdentity(_ appPath: String) throws -> (app: String, bin: String, bundleID: String) {
    let app = URL(fileURLWithPath: appPath).resolvingSymlinksInPath().path
    if app == "/Applications/Glance.app" || app.hasPrefix("/Applications/") {
        throw fail("refusing production app path: \(app)")
    }
    guard let bundle = Bundle(path: app), let executable = bundle.executableURL else {
        throw fail("not an app bundle: \(app)")
    }
    let bundleID = bundle.bundleIdentifier ?? ""
    if bundleID == "com.heyimteee.glance" {
        throw fail("refusing production bundle id: \(bundleID)")
    }
    guard FileManager.default.isExecutableFile(atPath: executable.path) else {
        throw fail("app executable missing: \(executable.path)")
    }
    return (app, executable.path, bundleID)
}

func sendCommand(_ session: VSSession, _ line: String, timeout: Double = 8.0) throws -> [String: Any] {
    let seqURL = URL(fileURLWithPath: session.runDir).appendingPathComponent("cmd.seq")
    let old = (try? String(contentsOf: seqURL, encoding: .utf8)).flatMap { UInt64($0.trimmingCharacters(in: .whitespacesAndNewlines)) } ?? 0
    let id = old + 1
    try "\(id)".write(to: seqURL, atomically: true, encoding: .utf8)
    let offset = ((try? FileManager.default.attributesOfItem(atPath: session.logPath))?[.size] as? NSNumber)?.uint64Value ?? 0
    let payload = "\(id) \(line)\n"
    let fd = open(session.fifoPath, O_WRONLY | O_NONBLOCK)
    guard fd >= 0 else {
        throw fail("cannot open command FIFO \(session.fifoPath): no reader (app not running?)")
    }
    payload.withCString { pointer in
        _ = write(fd, pointer, strlen(pointer))
    }
    close(fd)
    var found: [String: Any]?
    let ok = waitUntil(timeout: timeout, poll: answerPollSeconds) {
        let (lines, _) = logLines(session.logPath, from: offset)
        for object in lines where (object["event"] as? String) == "cmd_done" &&
            (object["id"] as? NSNumber)?.uint64Value == id {
            found = object
            return true
        }
        return false
    }
    guard ok, let object = found else { throw fail("command timed out: \(line)") }
    if (object["ok"] as? Bool) == false {
        throw fail("command failed: \(line): \(jsonString(object))")
    }
    return object
}

/// Fire-and-forget FIFO command (ordering is kept by the single FIFO reader). Used for injected
/// input, where waiting for each `cmd_done` would distort the driver's step timing.
func sendCommandNoWait(_ session: VSSession, _ line: String) {
    let seqURL = URL(fileURLWithPath: session.runDir).appendingPathComponent("cmd.seq")
    let old = (try? String(contentsOf: seqURL, encoding: .utf8)).flatMap { UInt64($0.trimmingCharacters(in: .whitespacesAndNewlines)) } ?? 0
    let id = old + 1
    try? "\(id)".write(to: seqURL, atomically: true, encoding: .utf8)
    let fd = open(session.fifoPath, O_WRONLY | O_NONBLOCK)
    guard fd >= 0 else { return }
    let payload = "\(id) \(line)\n"
    payload.withCString { pointer in
        _ = write(fd, pointer, strlen(pointer))
    }
    close(fd)
}

func startSession(appPath: String, id: String, hidden: Bool, dylib: String,
                  activationDebug: String? = nil, tracking: Bool = true,
                  pixelRule: Bool = true, extraEnv: [String: String] = [:],
                  config: [String: String] = [:], appArgs: [String] = [],
                  shelfText: String? = nil, settingsQa: Bool = true,
                  slot requestedSlot: Int? = nil) throws -> VSSession {
    let slot = try resolvedSlot(requestedSlot)
    let identity = try appIdentity(appPath)
    let allowedRoot = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("dev/glance-v13", isDirectory: true)
        .resolvingSymlinksInPath().standardizedFileURL
    let resolvedApp = URL(fileURLWithPath: appPath).resolvingSymlinksInPath().standardizedFileURL
    let underAllowedRoot = resolvedApp.path == allowedRoot.path ||
        resolvedApp.path.hasPrefix(allowedRoot.path + "/")
    guard underAllowedRoot else {
        throw fail("refusing app outside ~/dev/glance-v13: \(resolvedApp.path)")
    }
    guard identity.bundleID.hasPrefix("com.heyimteee.glance.dev") else {
        throw fail("refusing non-dev bundle id: \(identity.bundleID)")
    }
    let dylibURL = URL(fileURLWithPath: dylib).resolvingSymlinksInPath()
    guard FileManager.default.fileExists(atPath: dylibURL.path) else {
        throw fail("dylib missing: \(dylibURL.path)")
    }
    if !hidden {
        let approval = ProcessInfo.processInfo.environment["GLANCE_USER_APPROVED_AWAY"] ?? ""
        guard !approval.isEmpty else {
            throw fail("visible mode requires --user-approved-away <token>; idle time never authorizes")
        }
    }
    // ADR 0013: one lock per slot (`slots/<slot>/lock`), claimed atomically by mkdir; the
    // owner recorded in `lock/id` is "<slot>:<session id>" for stop-time ownership checks.
    let lockDir = cacheRoot().appendingPathComponent("slots", isDirectory: true)
        .appendingPathComponent("\(slot)", isDirectory: true)
        .appendingPathComponent("lock", isDirectory: true)
    try? FileManager.default.createDirectory(
        at: lockDir.deletingLastPathComponent(), withIntermediateDirectories: true)
    do {
        try FileManager.default.createDirectory(at: lockDir, withIntermediateDirectories: false)
    } catch {
        let owner = (try? String(contentsOf: lockDir.appendingPathComponent("id"), encoding: .utf8)) ?? "?"
        throw fail("session \(id) refused: another session is active in slot \(slot) (\(owner.trimmingCharacters(in: .whitespacesAndNewlines)))")
    }
    let lockID = lockDir.appendingPathComponent("id")
    try? "\(slot):\(id)".write(to: lockID, atomically: true, encoding: .utf8)
    var keepLock = false
    defer { if !keepLock { try? FileManager.default.removeItem(at: lockDir) } }
    let stamp = ISO8601DateFormatter().string(from: Date())
    let runDir = cacheRoot()
        .appendingPathComponent("runs", isDirectory: true)
        .appendingPathComponent("slot-\(slot)-\(stamp.replacingOccurrences(of: ":", with: "-"))-\(id)",
                                isDirectory: true)
    let home = runDir.appendingPathComponent("home", isDirectory: true)
    let dataDir = runDir.appendingPathComponent("data", isDirectory: true)
    let qaDir = runDir.appendingPathComponent("qa", isDirectory: true)
    for directory in [runDir, home, dataDir, qaDir] {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }
    if !config.isEmpty {
        let lines = config.map { "\($0.key) = \($0.value)" }.joined(separator: "\n") + "\n"
        try lines.write(to: dataDir.appendingPathComponent("config.toml"), atomically: true,
                        encoding: .utf8)
    }
    if let shelfText {
        let item: [String: Any] = [
            "id": "0123456789abcdef",
            "display_name": shelfText.split(separator: "\n").first.map(String.init) ?? shelfText,
            "text": shelfText,
            "char_count": shelfText.count,
            "added_epoch_secs": 0,
        ]
        let document: [String: Any] = ["version": 1, "items": [item]]
        let data = try JSONSerialization.data(withJSONObject: document,
                                              options: [.prettyPrinted, .sortedKeys])
        try data.write(to: dataDir.appendingPathComponent("shelf.json"))
    }
    let logPath = runDir.appendingPathComponent("vp.jsonl").path
    let fifoPath = runDir.appendingPathComponent("vp.cmd").path
    let appLog = runDir.appendingPathComponent("app.log")
    // A fresh inode per run avoids a stale dyld/AMFI path cache after a rebuild.
    let runDylib = runDir.appendingPathComponent("vpointer.dylib")
    try? FileManager.default.removeItem(at: runDylib)
    try FileManager.default.copyItem(at: dylibURL, to: runDylib)

    var environment = ProcessInfo.processInfo.environment
    for key in environment.keys where key.hasPrefix("GLANCE_") || key.hasPrefix("DYLD_") ||
        key == "HOME" || key == "VSESSION_DIR" || key == "VSESSION_SLOT" {
        environment.removeValue(forKey: key)
    }
    environment["VSESSION_SLOT"] = "\(slot)"
    environment["HOME"] = home.path
    environment["GLANCE_DATA_DIR"] = dataDir.path
    // A Stage test session runs on a notch-less virtual display; the simulated notch describes
    // that host display (harness builds only), so it is the one GLANCE_ variable passed through.
    if let simulatedNotch = ProcessInfo.processInfo.environment["GLANCE_SIMULATED_NOTCH"] {
        environment["GLANCE_SIMULATED_NOTCH"] = simulatedNotch
    }
    // Stage sessions: deliver driver input in-process (see VSDriver.deliver).
    if ProcessInfo.processInfo.environment["VSESSION_INJECT"] == "inproc" {
        environment["GLANCE_VINJECT"] = "inproc"
    }
    // Harness placement: QA_DIR also keeps the overlay's QA lifecycle (the prototype's working
    // setup). The activation scenario opts into the old activation path explicitly. A scenario
    // that must exercise the shipped Settings focus path passes `settingsQa: false`: the QA
    // branch keys and activates the panel explicitly and would hide the product rule (#155).
    if settingsQa {
        environment["GLANCE_SETTINGS_QA_DIR"] = qaDir.path
    }
    if let activationDebug {
        environment["GLANCE_SETTINGS_ACTIVATION_DEBUG"] = activationDebug
    }
    environment["GLANCE_VPOINTER_LOG"] = logPath
    environment["GLANCE_VPOINTER_CMD"] = fifoPath
    environment["GLANCE_VPOINTER_STATE"] = runDir.appendingPathComponent("vp.state").path
    environment["DYLD_INSERT_LIBRARIES"] = runDylib.path
    environment["GLANCE_VHIDDEN"] = hidden ? "1" : "0"
    environment["GLANCE_VFOCUS"] = "1"
    if tracking { environment["GLANCE_VTRACK"] = "1" }
    if !pixelRule { environment["GLANCE_VNOPIXEL"] = "1" }
    // The scenario's gear-path guard reads Rune's region trace; a caller may still pass
    // `--env RUNE_OVERLAY_TRACE_INPUT=0` to silence it.
    if environment["RUNE_OVERLAY_TRACE_INPUT"] == nil {
        environment["RUNE_OVERLAY_TRACE_INPUT"] = "1"
    }
    // Safety switches are harness-owned: a scenario may not turn off virtual focus, the
    // hidden window level, tracking, monitors, enforcement or the pixel rule. They can only
    // change non-safety diagnostics (VSTATUS/VCAPTURE/VLOG/VROUTE, and explicit canaries).
    let safetyReserved: Set<String> = [
        "HOME", "VSESSION_SLOT", "DYLD_INSERT_LIBRARIES", "GLANCE_DATA_DIR", "GLANCE_VPOINTER_LOG",
        "GLANCE_VPOINTER_CMD", "GLANCE_VHIDDEN", "GLANCE_VFOCUS", "GLANCE_VTRACK",
        "GLANCE_VMONITORS", "GLANCE_VENFORCE", "GLANCE_VNOPIXEL",
    ]
    for (key, value) in extraEnv {
        let allowed = key.hasPrefix("GLANCE_") || key == "RUNE_OVERLAY_TRACE_INPUT"
        if allowed && !safetyReserved.contains(key) { environment[key] = value }
    }

    let process = Process()
    process.executableURL = URL(fileURLWithPath: identity.bin)
    process.arguments = appArgs
    process.currentDirectoryURL = runDir
    process.environment = environment
    FileManager.default.createFile(atPath: appLog.path, contents: nil)
    let logHandle = try FileHandle(forWritingTo: appLog)
    process.standardOutput = logHandle
    process.standardError = logHandle
    setpriority(PRIO_PROCESS, 0, 10)   // the test app inherits nice 10; no wrapper strips DYLD_*
    try process.run()
    let pid = process.processIdentifier
    let session = VSSession(
        pid: pid, app: identity.app, bin: identity.bin, bundleID: identity.bundleID,
        runDir: runDir.path, home: home.path, dataDir: dataDir.path, qaDir: qaDir.path,
        logPath: logPath, fifoPath: fifoPath, hidden: hidden, startedAt: stamp,
        startStamp: processStartStamp(pid), id: id, slot: slot)
    // Every failure after the app process started must release the
    // slot: the catch below stops our app (best effort) before
    // rethrowing, so a timeout here can never leak the process, its
    // slot lock, or its current-<slot> pointer into later runs. The
    // start must release the slot on failure, not wedge it.
    do {
        try saveSession(session)
        keepLock = true

        let installed = waitUntil(timeout: 15) {
            let (lines, _) = logLines(logPath, from: 0)
            return lines.contains { ($0["event"] as? String) == "installed" ||
                                    ($0["event"] as? String) == "install_abort" }
        }
        let (installLines, _) = logLines(logPath, from: 0)
        if installLines.contains(where: { ($0["event"] as? String) == "install_abort" }) {
            let abort = installLines.last { ($0["event"] as? String) == "install_abort" }!
            throw fail("dylib refused to install: \(jsonString(abort))")
        }
        guard installed else {
            throw fail("dylib did not install within 15 s; app log: \(tail(appLog.path))")
        }

        // Wait for the app's first window before preflight (a transient empty app must not fail the
        // session closed).
        var sawWindow = false
        _ = waitUntil(timeout: 12) {
            if let state = try? sendCommand(session, "state", timeout: 2),
               let result = state["result"] as? [String: Any],
               let windows = result["windows"] as? [[String: Any]], !windows.isEmpty {
                sawWindow = true
                return true
            }
            return false
        }
        guard sawWindow else {
            throw fail("app has no window after 12 s")
        }
        // The first window is often the status item; the hidden notch window can follow a moment
        // later (seen in Stage sessions). Retry preflight briefly so that race is not a failure; a
        // window that never arrives still fails after the deadline.
        var preflight = try sendCommand(session, "preflight", timeout: 10)
        let preflightDeadline = Date().addingTimeInterval(6)
        while ((preflight["result"] as? [String: Any])?["ok"] as? Bool) != true,
              Date() < preflightDeadline {
            Thread.sleep(forTimeInterval: 0.5)
            preflight = try sendCommand(session, "preflight", timeout: 10)
        }
        guard let result = preflight["result"] as? [String: Any],
              (result["ok"] as? Bool) == true else {
            throw fail("preflight failed: \(jsonString(preflight))")
        }
        // Liveness gate: a slot1 app can answer preflight and then
        // stop polling its command FIFO (round-3 parallel slot1 went
        // silent after diag.session_start while slot0 worked; no
        // product single-instance lock was found — parallel lanes may
        // need a product-side fix). Fail fast here with a clear error
        // instead of hanging every later runner command: the catch
        // above stops the app and releases the slot.
        do {
            _ = try sendCommand(session, "state", timeout: 3)
        } catch {
            // Distinguish the two failure shapes: round-5 slot1 evidence
            // is a pid that is GONE (app exited after preflight, no
            // crash report) rather than a hung main thread. Either way
            // the catch above stops/releases the slot; the message
            // must say which one the Mac actually did.
            if processAlive(session.pid) {
                throw fail("app unresponsive after preflight on slot \(slot) "
                    + "(pid alive but state command timed out; parallel slot "
                    + "unavailable, session stopped and slot released): \(error)")
            }
            throw fail("app exited after preflight on slot \(slot) "
                + "(pid \(session.pid) gone, FIFO without reader; parallel "
                + "slot unavailable, slot released): \(error)")
        }
        return session
    } catch {
        _ = try? stopSession(session)
        throw error
    }
}

@discardableResult
func stopSession(_ session: VSSession, quiet: Bool = false) throws -> [String: Any] {
    _ = quiet  // kept for the scenario runner's call site; the caller prints the answer
    var identityError: String?
    if processAlive(session.pid) {
        let path = processPath(session.pid)
        let stamp = processStartStamp(session.pid)
        if path == session.bin && stamp == session.startStamp {
            kill(session.pid, SIGTERM)
            let exited = waitUntil(timeout: 5) { !processAlive(session.pid) }
            if !exited {
                kill(session.pid, SIGKILL)
                _ = waitUntil(timeout: 2) { !processAlive(session.pid) }
            }
        } else {
            // Refuse to kill a pid that is no longer our app, but still
            // release this session's slot lock and pointers below: they
            // name our runDir, and skipping them wedges the slot forever
            // (a timed-out start must fail closed, not leak the slot).
            identityError = "refusing to stop pid \(session.pid): "
                + "identity changed (path=\(path), stamp=\(stamp))"
        }
    }
    let stopped = URL(fileURLWithPath: session.runDir).appendingPathComponent("stopped")
    try? "\(Date())\n".write(to: stopped, atomically: true, encoding: .utf8)
    // Remove only pointers that still name this run, so stopping a stale session can never
    // detach a newer sibling that reused the slot or id after this one died.
    for pointer in [currentSlotFile(session.slot), currentFile(for: session.id)] {
        if pointerTarget(pointer) == session.runDir {
            try? FileManager.default.removeItem(at: pointer)
        }
    }
    if pointerTarget(currentFile()) == session.runDir {
        try? FileManager.default.removeItem(at: currentFile())
    }
    let lockDir = cacheRoot().appendingPathComponent("slots", isDirectory: true)
        .appendingPathComponent("\(session.slot)", isDirectory: true)
        .appendingPathComponent("lock", isDirectory: true)
    if let owner = try? String(contentsOf: lockDir.appendingPathComponent("id"), encoding: .utf8) {
        let recorded = owner.trimmingCharacters(in: .whitespacesAndNewlines)
        if recorded == "\(session.slot):\(session.id)" || recorded == session.id {
            try? FileManager.default.removeItem(at: lockDir)
        }
    }
    if let identityError {
        throw fail(identityError)
    }
    return ["ok": true, "stopped": session.pid, "run_dir": session.runDir]
}

func tail(_ path: String, lines: Int = 20) -> String {
    guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return "(no log)" }
    return text.split(separator: "\n").suffix(lines).joined(separator: "\n")
}
