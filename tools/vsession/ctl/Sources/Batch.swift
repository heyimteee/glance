import Foundation
import Darwin

/// A batch is one process that keeps the session and answers one JSON object per input line.
///
/// It deliberately reuses `runCommand`: a batch line and a single invocation take the same
/// handler, the same session lookup and the same timeouts. The only differences are that the
/// session is loaded once and that an error is answered instead of exiting the process.
func splitCommandLine(_ line: String) -> [String] {
    var result: [String] = []
    var current = ""
    var quote: Character?
    var escaped = false
    for character in line {
        if escaped {
            current.append(character)
            escaped = false
            continue
        }
        if character == "\\" && quote != "'" {
            escaped = true
            continue
        }
        if let active = quote {
            if character == active { quote = nil } else { current.append(character) }
            continue
        }
        if character == "\"" || character == "'" {
            quote = character
            continue
        }
        if character.isWhitespace {
            if !current.isEmpty {
                result.append(current)
                current = ""
            }
            continue
        }
        current.append(character)
    }
    if !current.isEmpty { result.append(current) }
    return result
}

/// Reads complete newline-terminated lines from stdin without buffering past a poll.
///
/// `readLine()` would block until a line arrives, so a batch whose app died while idle would
/// not end. Polling the descriptor lets the loop notice the missing session between lines.
final class BatchInput {
    private var pending: [UInt8] = []
    private var atEOF = false

    func nextLine(sessionAlive: () -> Bool) -> String? {
        while true {
            if let newline = pending.firstIndex(of: 0x0A) {
                let line = String(decoding: pending[..<newline], as: UTF8.self)
                pending.removeFirst(newline + 1)
                return line
            }
            if atEOF { return nil }
            var descriptor = pollfd(fd: STDIN_FILENO, events: Int16(POLLIN), revents: 0)
            let ready = poll(&descriptor, 1, 250)
            if ready == 0 {
                if !sessionAlive() { return nil }
                continue
            }
            if ready < 0 {
                if errno == EINTR { continue }
                return nil
            }
            if (descriptor.revents & Int16(POLLIN)) != 0 {
                var buffer = [UInt8](repeating: 0, count: 4096)
                let count = buffer.withUnsafeMutableBytes {
                    Darwin.read(STDIN_FILENO, $0.baseAddress, $0.count)
                }
                if count > 0 {
                    pending.append(contentsOf: buffer[0..<count])
                    continue
                }
                if count < 0 && errno == EINTR { continue }
                atEOF = true
                return nil
            }
            if (descriptor.revents & (Int16(POLLHUP) | Int16(POLLERR))) != 0 {
                var buffer = [UInt8](repeating: 0, count: 4096)
                let count = buffer.withUnsafeMutableBytes {
                    Darwin.read(STDIN_FILENO, $0.baseAddress, $0.count)
                }
                if count > 0 {
                    pending.append(contentsOf: buffer[0..<count])
                    continue
                }
                atEOF = true
                return nil
            }
        }
    }
}

struct BatchTiming {
    let loadMS: Double
    let started: Date
    var commands = 0
    var dispatchMS = 0.0
}

func writeBatchAnswer(_ object: [String: Any]) {
    print(jsonString(object))
    fflush(stdout)
}

func runBatch(explicit: String?) throws -> Int32 {
    answerPollSeconds = 0.002
    let started = Date()
    // The session is loaded once. `--session` on an individual line would silently switch what
    // the following answers mean, so it is refused instead of honoured.
    var session = try loadSession(explicit)
    let loadMS = Date().timeIntervalSince(started) * 1000
    var timing = BatchTiming(loadMS: loadMS, started: started)
    let input = BatchInput()
    while let raw = input.nextLine(sessionAlive: { processAlive(session.pid) }) {
        let line = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if line.isEmpty { continue }
        let lineArguments = splitCommandLine(line)
        if lineArguments.isEmpty { continue }
        if lineArguments.contains("--session") {
            writeBatchAnswer(["ok": false,
                              "error": "batch keeps the session it started with; --session is not allowed on a line"])
            continue
        }
        let commandStarted = Date()
        do {
            let outcome = try runCommand(lineArguments, sessionSource: { session })
            if let replacement = outcome.session { session = replacement }
            writeBatchAnswer(outcome.object)
            timing.commands += 1
            timing.dispatchMS += Date().timeIntervalSince(commandStarted) * 1000
            if outcome.sessionGone { break }
            if !processAlive(session.pid) { break }
        } catch {
            let message = "\(error)"
            writeBatchAnswer(["ok": false, "error": message])
            timing.commands += 1
            timing.dispatchMS += Date().timeIntervalSince(commandStarted) * 1000
            if !processAlive(session.pid) || message.contains("no reader") { break }
        }
    }
    if ProcessInfo.processInfo.environment["VSESSION_TIMING"] != nil {
        let totalMS = Date().timeIntervalSince(timing.started) * 1000
        let line = "batch timing commands=\(timing.commands) load_ms="
            + String(format: "%.1f", timing.loadMS) + " dispatch_ms="
            + String(format: "%.1f", timing.dispatchMS) + " total_ms="
            + String(format: "%.1f", totalMS) + "\n"
        FileHandle.standardError.write(Data(line.utf8))
    }
    return 0
}
