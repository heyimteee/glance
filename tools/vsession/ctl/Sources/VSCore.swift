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

func activeSessionFiles() -> [URL] {
    let entries = (try? FileManager.default.contentsOfDirectory(
        at: cacheRoot(), includingPropertiesForKeys: nil)) ?? []
    return entries.filter { $0.lastPathComponent.hasPrefix("current-") }
}

func loadSession(_ explicit: String? = nil) throws -> VSSession {
    let path: URL
    if let explicit { path = URL(fileURLWithPath: explicit) }
    else if let env = ProcessInfo.processInfo.environment["VSESSION_DIR"] {
        path = URL(fileURLWithPath: env)
    } else {
        let active = activeSessionFiles()
        if active.count > 1 {
            throw fail("multiple active sessions; pass --session <run-dir>")
        }
        let pointer = active.first ?? currentFile()
        let text = try? String(contentsOf: pointer, encoding: .utf8)
        guard let text, !text.isEmpty else { throw fail("no current session") }
        path = URL(fileURLWithPath: text.trimmingCharacters(in: .whitespacesAndNewlines))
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
    try session.runDir.write(to: currentFile(for: session.id), atomically: true, encoding: .utf8)
    try session.runDir.write(to: currentFile(), atomically: true, encoding: .utf8)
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
