import Foundation
import AppKit

func scenarioCLI() throws {
    var arguments = Array(CommandLine.arguments.dropFirst())
    guard let name = arguments.first else {
        throw fail("usage: vsession-scenario <hidden-flow|reg027|reg076|menu-settings|activation|preflight> [--app path] [--session dir] [--activation-debug immediate] [--expect-fail]")
    }
    arguments.removeFirst()
    func option(_ key: String) -> String? {
        guard let index = arguments.firstIndex(of: key), arguments.count > index + 1 else { return nil }
        return arguments[index + 1]
    }
    let expectFail = arguments.contains("--expect-fail")
    let app = option("--app")
    let sessionPath = option("--session")
    let activationDebug = option("--activation-debug")

    var session: VSSession?
    var started = false
    if let sessionPath {
        session = try loadSession(sessionPath)
    } else if let app {
        let id = option("--id") ?? name
        let defaultDylib = URL(fileURLWithPath: CommandLine.arguments[0])
            .deletingLastPathComponent().appendingPathComponent("vpointer.dylib").path
        let dylib = option("--dylib") ?? ProcessInfo.processInfo.environment["VSESSION_DYLIB"] ?? defaultDylib
        session = try startSession(appPath: app, id: id, hidden: true, dylib: dylib,
                                   activationDebug: activationDebug,
                                   tracking: !arguments.contains("--no-track"),
                                   pixelRule: !arguments.contains("--no-pixel"))
        started = true
    } else {
        throw fail("scenario needs --app or --session")
    }
    guard let session else { throw fail("no session") }

    let runner = VSRunner(session: session)
    let known = scenarioNamed(name, runner)
    if !known { throw fail("unknown scenario: \(name)") }

    let pass = runner.checks.filter { $0.ok }.count
    let failCount = runner.checks.count - pass
    let ok = failCount == 0 && !runner.checks.isEmpty
    let summary: [String: Any] = [
        "ok": ok,
        "scenario": name,
        "session": session.runDir,
        "pid": session.pid,
        "pass": pass,
        "fail": failCount,
        "checks": runner.checks.map { $0.object },
    ]
    printJSON(summary)
    if started { try? stopSession(session, quiet: true) }
    if expectFail {
        exit(ok ? 1 : 0)
    }
    exit(ok ? 0 : 1)
}

do {
    try scenarioCLI()
} catch {
    printJSON(["ok": false, "error": "\(error)"])
    exit(1)
}
