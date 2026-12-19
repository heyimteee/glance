import Foundation

struct VSSession: Codable {
    let pid: Int32
    let app: String
    let bin: String
    let bundleID: String
    let runDir: String
    let home: String
    let dataDir: String
    let qaDir: String
    let logPath: String
    let fifoPath: String
    let hidden: Bool
    let startedAt: String
    let startStamp: String
    let id: String
    /// Parallel hidden lane (ADR 0013): 0...1 (clamped below wallpaper base + 17). Session
    /// files written before slots existed carry no `slot` key and decode as slot 0, so old
    /// single-session state keeps working.
    let slot: Int

    enum CodingKeys: String, CodingKey {
        case pid, app, bin, bundleID, runDir, home, dataDir, qaDir, logPath, fifoPath,
             hidden, startedAt, startStamp, id, slot
    }

    init(pid: Int32, app: String, bin: String, bundleID: String, runDir: String,
         home: String, dataDir: String, qaDir: String, logPath: String, fifoPath: String,
         hidden: Bool, startedAt: String, startStamp: String, id: String, slot: Int = 0) {
        self.pid = pid
        self.app = app
        self.bin = bin
        self.bundleID = bundleID
        self.runDir = runDir
        self.home = home
        self.dataDir = dataDir
        self.qaDir = qaDir
        self.logPath = logPath
        self.fifoPath = fifoPath
        self.hidden = hidden
        self.startedAt = startedAt
        self.startStamp = startStamp
        self.id = id
        self.slot = slot
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        pid = try container.decode(Int32.self, forKey: .pid)
        app = try container.decode(String.self, forKey: .app)
        bin = try container.decode(String.self, forKey: .bin)
        bundleID = try container.decode(String.self, forKey: .bundleID)
        runDir = try container.decode(String.self, forKey: .runDir)
        home = try container.decode(String.self, forKey: .home)
        dataDir = try container.decode(String.self, forKey: .dataDir)
        qaDir = try container.decode(String.self, forKey: .qaDir)
        logPath = try container.decode(String.self, forKey: .logPath)
        fifoPath = try container.decode(String.self, forKey: .fifoPath)
        hidden = try container.decode(Bool.self, forKey: .hidden)
        startedAt = try container.decode(String.self, forKey: .startedAt)
        startStamp = try container.decode(String.self, forKey: .startStamp)
        id = try container.decode(String.self, forKey: .id)
        slot = try container.decodeIfPresent(Int.self, forKey: .slot) ?? 0
    }

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(pid, forKey: .pid)
        try container.encode(app, forKey: .app)
        try container.encode(bin, forKey: .bin)
        try container.encode(bundleID, forKey: .bundleID)
        try container.encode(runDir, forKey: .runDir)
        try container.encode(home, forKey: .home)
        try container.encode(dataDir, forKey: .dataDir)
        try container.encode(qaDir, forKey: .qaDir)
        try container.encode(logPath, forKey: .logPath)
        try container.encode(fifoPath, forKey: .fifoPath)
        try container.encode(hidden, forKey: .hidden)
        try container.encode(startedAt, forKey: .startedAt)
        try container.encode(startStamp, forKey: .startStamp)
        try container.encode(id, forKey: .id)
        try container.encode(slot, forKey: .slot)
    }
}

enum VSError: Error, CustomStringConvertible {
    case failure(String)
    var description: String {
        switch self { case .failure(let message): return message }
    }
}

func fail(_ message: String) -> VSError { .failure(message) }

func cacheRoot() -> URL {
    let base = FileManager.default.homeDirectoryForCurrentUser
        .appendingPathComponent("Library/Caches/glance-vsession", isDirectory: true)
    try? FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
    return base
}

func currentFile() -> URL { cacheRoot().appendingPathComponent("current") }

func currentFile(for id: String) -> URL {
    let safe = id.map { character in
        character.isLetter || character.isNumber || character == "-" || character == "_"
            ? String(character) : "_"
    }.joined()
    return cacheRoot().appendingPathComponent("current-\(safe)")
}

/// The per-slot pointer (`current-<slot>`, ADR 0013). Slot 0's pointer coexists with the
/// legacy shared `current` file so pre-slot callers keep resolving the slot-0 session.
func currentSlotFile(_ slot: Int) -> URL {
    cacheRoot().appendingPathComponent("current-\(slot)")
}

func validatedSlot(_ value: Int) throws -> Int {
    guard (0...1).contains(value) else {
        throw fail(
            "invalid slot \(value); expected --slot 0...1 (wallpaper begins at base + 17)")
    }
    return value
}

func parseSlotValue(_ raw: String) throws -> Int {
    guard let value = Int(raw) else {
        throw fail(
            "invalid slot \(raw); expected --slot 0...1 (wallpaper begins at base + 17)")
    }
    return try validatedSlot(value)
}

/// The slot named by the environment, or nil when `VSESSION_SLOT` is unset. A set but
/// invalid value is an error, never a guess at another slot.
func slotFromEnvironment() throws -> Int? {
    guard let raw = ProcessInfo.processInfo.environment["VSESSION_SLOT"] else { return nil }
    return try parseSlotValue(raw)
}

/// An explicit slot wins; otherwise `VSESSION_SLOT`; otherwise the single-session slot 0.
func resolvedSlot(_ explicit: Int? = nil) throws -> Int {
    if let explicit { return try validatedSlot(explicit) }
    return try slotFromEnvironment() ?? 0
}

func activeSessionFiles() -> [URL] {
    let entries = (try? FileManager.default.contentsOfDirectory(
        at: cacheRoot(), includingPropertiesForKeys: nil)) ?? []
    return entries.filter { $0.lastPathComponent.hasPrefix("current-") }
}

func pointerTarget(_ file: URL) -> String? {
    guard let text = try? String(contentsOf: file, encoding: .utf8) else { return nil }
    let target = text.trimmingCharacters(in: .whitespacesAndNewlines)
    return target.isEmpty ? nil : target
}

func loadSession(_ explicit: String? = nil, slot namedSlot: Int? = nil) throws -> VSSession {
    let path: URL
    if let explicit {
        path = URL(fileURLWithPath: explicit)
    } else if namedSlot != nil || ProcessInfo.processInfo.environment["VSESSION_SLOT"] != nil {
        // A named slot resolves only through its own pointer: never fall back to another
        // slot's session (or the shared slot-0 pointer) when this slot has none.
        let slot = try resolvedSlot(namedSlot)
        guard let target = pointerTarget(currentSlotFile(slot)) else {
            throw fail("no current session for slot \(slot)")
        }
        path = URL(fileURLWithPath: target)
    } else if let env = ProcessInfo.processInfo.environment["VSESSION_DIR"] {
        path = URL(fileURLWithPath: env)
    } else {
        // Unqualified lookup: every pointer (per-id, per-slot and the legacy shared file)
        // must agree on one run directory, otherwise refuse rather than guess.
        var targets = Set<String>()
        for pointer in activeSessionFiles() + [currentFile()] {
            if let target = pointerTarget(pointer) { targets.insert(target) }
        }
        if targets.count > 1 {
            throw fail("multiple active sessions; pass --session <run-dir> or --slot <0...1>")
        }
        guard let target = targets.first else { throw fail("no current session") }
        path = URL(fileURLWithPath: target)
    }
    let file = path.hasDirectoryPath ? path.appendingPathComponent("session.json") : path
    let data = try Data(contentsOf: file)
    return try JSONDecoder().decode(VSSession.self, from: data)
}

func saveSession(_ session: VSSession) throws {
    let dir = URL(fileURLWithPath: session.runDir)
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let data = try JSONEncoder().encode(session)
    try data.write(to: dir.appendingPathComponent("session.json"))
    try session.runDir.write(to: currentSlotFile(session.slot), atomically: true, encoding: .utf8)
    // A bare-digit id ("0" or "1") would collide with a slot pointer name; the slot pointer
    // above already names this run, so only non-slot-like ids get their own pointer file.
    let idIsSlotName = ["0", "1"].contains(session.id)
    if !idIsSlotName {
        try session.runDir.write(to: currentFile(for: session.id), atomically: true, encoding: .utf8)
    }
    if session.slot == 0 {
        try session.runDir.write(to: currentFile(), atomically: true, encoding: .utf8)
    }
}

func jsonString(_ object: Any, pretty: Bool = false) -> String {
    let data = try? JSONSerialization.data(
        withJSONObject: object,
        options: pretty ? [.prettyPrinted, .sortedKeys] : [.sortedKeys])
    return data.flatMap { String(data: $0, encoding: .utf8) } ?? "{}"
}

func printJSON(_ object: Any) {
    print(jsonString(object, pretty: true))
}

func logLines(_ path: String, from offset: UInt64) -> (lines: [[String: Any]], next: UInt64) {
    guard let handle = FileHandle(forReadingAtPath: path) else { return ([], offset) }
    defer { try? handle.close() }
    let size = (try? handle.seekToEnd()) ?? 0
    if offset > size { return ([], size) }
    try? handle.seek(toOffset: offset)
    let data = handle.readDataToEndOfFile()
    var lines: [[String: Any]] = []
    for raw in data.split(separator: 0x0A) {
        if let object = try? JSONSerialization.jsonObject(with: Data(raw)) as? [String: Any] {
            lines.append(object)
        }
    }
    return (lines, size)
}

/// How often `sendCommand` looks for the app's answer. Only `batch` lowers it; single commands
/// and the hidden scenarios keep their pace. Reading the log doesn't touch the app.
var answerPollSeconds = 0.05

func waitUntil(timeout: Double, poll: Double = 0.05, _ condition: () -> Bool) -> Bool {
    let deadline = Date().addingTimeInterval(timeout)
    while Date() < deadline {
        if condition() { return true }
        Thread.sleep(forTimeInterval: poll)
    }
    return condition()
}

func run(_ executable: String, _ arguments: [String]) -> (Int32, String) {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: executable)
    process.arguments = arguments
    let pipe = Pipe()
    process.standardOutput = pipe
    process.standardError = pipe
    do { try process.run() } catch { return (-1, "\(error)") }
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    return (process.terminationStatus, String(data: data, encoding: .utf8) ?? "")
}

func hidIdleSeconds() -> Double {
    let task = Process()
    task.executableURL = URL(fileURLWithPath: "/usr/sbin/ioreg")
    task.arguments = ["-c", "IOHIDSystem"]
    let pipe = Pipe()
    task.standardOutput = pipe
    try? task.run()
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    task.waitUntilExit()
    let text = String(data: data, encoding: .utf8) ?? ""
    guard let range = text.range(of: "\"HIDIdleTime\"") else { return 0 }
    let rest = text[range.upperBound...].drop { !$0.isNumber }
    let digits = rest.prefix { $0.isNumber }
    guard let ns = Double(digits) else { return 0 }
    return ns / 1_000_000_000.0
}

func processPath(_ pid: Int32) -> String {
    var buffer = [CChar](repeating: 0, count: 4096)
    let length = proc_pidpath(pid, &buffer, UInt32(buffer.count))
    return length > 0 ? String(cString: buffer) : ""
}

func processStartStamp(_ pid: Int32) -> String {
    let (status, output) = run("/bin/ps", ["-p", "\(pid)", "-o", "lstart="])
    return status == 0 ? output.trimmingCharacters(in: .whitespacesAndNewlines) : ""
}

func processAlive(_ pid: Int32) -> Bool {
    kill(pid, 0) == 0
}
