import Foundation
import AppKit

// The synthetic MediaRemote adapter stub, generated per launch for a
// data scenario that declares GLANCE_MEDIAREMOTE_ADAPTER_DIR. Verbatim
// from scripts/vsession-compact-time-hidden.sh: it reports a short
// 0:28 / 4:09 track until the GLANCE_COMPACT_TIME_ADVANCE marker exists,
// then the long 33:34 / 1:00:09 track the compact-time probe captures.
let syntheticMediaAdapterScript = #"""
#!/usr/bin/perl
use strict;
use warnings;
$| = 1;
my $framework = shift @ARGV;
my $command = shift @ARGV;
if (!defined $command) { exit 2; }
if ($command =~ /TestClient/) {
    shift @ARGV;
    exit 0;
}
if ($command eq 'test') { exit 0; }
my $advance = $ENV{GLANCE_COMPACT_TIME_ADVANCE} // '';
my $long = $advance ne '' && -e $advance;
my $payload = $long
  ? '{"bundleIdentifier":"test.browser","title":"Long compact probe","artist":"Synthetic",' .
    '"durationMicros":3609000000,"elapsedTimeMicros":2014000000,"playbackRate":1,"playing":true}'
  : '{"bundleIdentifier":"test.browser","title":"Short compact probe","artist":"Synthetic",' .
    '"durationMicros":249000000,"elapsedTimeMicros":28000000,"playbackRate":1,"playing":true}';
if ($command eq 'get') { print $payload, "\n"; exit 0; }
if ($command eq 'stream') {
    while (1) {
        my $advanced = $advance ne '' && -e $advance;
        my $now = $advanced
          ? '{"bundleIdentifier":"test.browser","title":"Long compact probe","artist":"Synthetic",' .
            '"durationMicros":3609000000,"elapsedTimeMicros":2014000000,"playbackRate":1,"playing":true}'
          : '{"bundleIdentifier":"test.browser","title":"Short compact probe","artist":"Synthetic",' .
            '"durationMicros":249000000,"elapsedTimeMicros":28000000,"playbackRate":1,"playing":true}';
        print '{"type":"data","diff":false,"payload":', $now, '}', "\n";
        select undef, undef, undef, 0.25;
    }
}
exit 0;
"""#

/// Writes the synthetic adapter layout the product's AdapterPaths
/// completeness check expects (media_adapter.rs):
/// `<dir>/mediaremote-adapter.pl`, `<dir>/MediaRemoteAdapter.framework/
/// MediaRemoteAdapter`, `<dir>/MediaRemoteAdapterTestClient`.
func generateSyntheticMediaAdapter(at dir: String) throws {
    let fm = FileManager.default
    let framework = URL(fileURLWithPath: dir)
        .appendingPathComponent("MediaRemoteAdapter.framework", isDirectory: true)
    try fm.createDirectory(at: framework, withIntermediateDirectories: true)
    try Data().write(to: framework.appendingPathComponent("MediaRemoteAdapter"))
    try Data().write(to: URL(fileURLWithPath: dir)
        .appendingPathComponent("MediaRemoteAdapterTestClient"))
    let scriptURL = URL(fileURLWithPath: dir)
        .appendingPathComponent("mediaremote-adapter.pl")
    try syntheticMediaAdapterScript.write(to: scriptURL, atomically: true, encoding: .utf8)
    try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: scriptURL.path)
}

/// Expands the data-scenario launch-env "{tmp}" token into a fresh
/// per-run temp root (created here, removed by the caller after the
/// session stops). When the expanded env declares a media adapter dir
/// under that root, the synthetic stub is generated there; an adapter
/// dir outside the root is refused rather than written to.
func prepareDataLaunchEnv(_ env: [String: String]) throws
    -> (env: [String: String], tempRoot: String?) {
    guard env.values.contains(where: { $0.contains("{tmp}") }) else {
        return (env, nil)
    }
    let root = URL(fileURLWithPath: NSTemporaryDirectory())
        .appendingPathComponent("glance-data-launch-\(UUID().uuidString)",
                                  isDirectory: true).path
    try FileManager.default.createDirectory(atPath: root,
                                             withIntermediateDirectories: true)
    var expanded: [String: String] = [:]
    for (key, value) in env {
        expanded[key] = value.replacingOccurrences(of: "{tmp}", with: root)
    }
    if let adapterDir = expanded["GLANCE_MEDIAREMOTE_ADAPTER_DIR"] {
        guard adapterDir.hasPrefix(root + "/") else {
            throw fail("generated media adapter dir must live under the {tmp} root: \(adapterDir)")
        }
        try generateSyntheticMediaAdapter(at: adapterDir)
    }
    return (expanded, root)
}

func scenarioCLI() throws {
    var arguments = Array(CommandLine.arguments.dropFirst())
    guard let name = arguments.first else {
        throw fail("usage: vsession-scenario <hidden-flow|reg027|reg076|menu-settings|settings-close-focus|settings-scroll|settings-size|reg-t155|shelf-hotkey|activation|preflight|gear-click-right-after-wake-negative|data> [--data-scenario path] [--app path] [--session dir] [--slot 0...1] [--activation-debug immediate] [--no-settings-qa] [--expect-fail=check[,check]]")
    }
    arguments.removeFirst()
    if name == "safety-self-test" {
        exit(safetySelfTest() ? 0 : 1)
    }
    func option(_ key: String) -> String? {
        guard let index = arguments.firstIndex(of: key), arguments.count > index + 1 else { return nil }
        return arguments[index + 1]
    }
    var expectFailTargets: [String] = []
    var argIndex = 0
    while argIndex < arguments.count {
        let argument = arguments[argIndex]
        if argument.hasPrefix("--expect-fail") {
            let value: String
            if let equals = argument.firstIndex(of: "=") {
                value = String(argument[argument.index(after: equals)...])
            } else if argIndex + 1 < arguments.count && !arguments[argIndex + 1].hasPrefix("--") {
                value = arguments[argIndex + 1]
            } else {
                throw fail("--expect-fail needs target check id(s): --expect-fail=check[,check]")
            }
            expectFailTargets = value.split(separator: ",").map {
                $0.trimmingCharacters(in: .whitespaces)
            }.filter { !$0.isEmpty }
            if expectFailTargets.isEmpty {
                throw fail("--expect-fail needs at least one target check id")
            }
        }
        argIndex += 1
    }
    let expectFail = !expectFailTargets.isEmpty
    let app = option("--app")
    let sessionPath = option("--session")
    var activationDebug = option("--activation-debug")
    var settingsQa = !arguments.contains("--no-settings-qa")
    // #167/#168 data scenarios: pre-parse the spec before any session starts
    // so startSession and the VSRunner use the spec's exact settingsQa and
    // activationDebug. An explicit CLI flag that contradicts the spec is
    // refused; with no explicit flag the spec alone decides.
    var dataSpec: DataScenarioSpec?
    var dataScenarioPath: String?
    if name == "data" {
        guard let path = option("--data-scenario"), !path.isEmpty,
              !path.hasPrefix("--") else {
            throw fail("usage: vsession-scenario data --data-scenario <path> --app <app> [--session dir] [--slot 0...1] [--id <id>] [--expect-fail=check[,check]]")
        }
        dataScenarioPath = path
        let spec = try loadDataScenarioSpec(atPath: path)
        dataSpec = spec
        if arguments.contains("--no-settings-qa") && spec.settingsQa {
            throw fail("--no-settings-qa contradicts data scenario settings_qa=true")
        }
        if let cliActivationDebug = activationDebug, cliActivationDebug != spec.activationDebug {
            throw fail("--activation-debug \(cliActivationDebug) contradicts data scenario activation_debug \(spec.activationDebug ?? "null")")
        }
        settingsQa = spec.settingsQa
        activationDebug = spec.activationDebug
        if sessionPath != nil,
           !(spec.appArgs?.isEmpty ?? true) || !(spec.env?.isEmpty ?? true)
               || !(spec.config?.isEmpty ?? true) {
            throw fail("data scenario app_args/env/config require launching with --app; "
                + "a loaded session cannot be relaunched with them")
        }
    } else if arguments.contains("--data-scenario") {
        throw fail("--data-scenario requires the data scenario (vsession-scenario data --data-scenario <path>)")
    }
    if !settingsQa && activationDebug != nil {
        throw fail("--no-settings-qa cannot be combined with --activation-debug")
    }
    var slot: Int?
    if arguments.contains("--slot") {
        guard let rawSlot = option("--slot") else {
            throw fail("invalid slot: --slot needs a value 0...1 (wallpaper begins at base + 17)")
        }
        slot = try parseSlotValue(rawSlot)
    }
    let visible = arguments.contains("--visible")
    if visible {
        guard let approval = option("--user-approved-away"), !approval.isEmpty,
              !approval.hasPrefix("--") else {
            throw fail("visible mode requires --user-approved-away <token>; idle time never authorizes")
        }
        setenv("GLANCE_USER_APPROVED_AWAY", approval, 1)
    }

    var session: VSSession?
    var started = false
    var dataLaunchTempRoot: String?
    if let sessionPath {
        session = try loadSession(sessionPath, slot: slot)
    } else if let app {
        let id = option("--id") ?? name
        let defaultDylib = URL(fileURLWithPath: CommandLine.arguments[0])
            .deletingLastPathComponent().appendingPathComponent("vpointer.dylib").path
        let dylib = option("--dylib") ?? ProcessInfo.processInfo.environment["VSESSION_DYLIB"] ?? defaultDylib
        var extraEnv: [String: String] = [:]
        var index = 0
        while index + 1 < arguments.count {
            if arguments[index] == "--env",
               let split = arguments[index + 1].split(separator: "=", maxSplits: 1).first {
                extraEnv[String(split)] = String(arguments[index + 1].dropFirst(split.count + 1))
                index += 2
                continue
            }
            index += 1
        }
        // Data-scenario launch contract: spec app_args/env apply at this
        // launch (compact-time's harness arg + probe env). CLI --env wins
        // over spec env on conflict; "{tmp}" expands per run and a
        // declared adapter dir is generated under it.
        var launchEnv = extraEnv
        var launchArgs: [String] = []
        if let spec = dataSpec {
            launchArgs = spec.appArgs ?? []
            for (key, value) in spec.env ?? [:] where launchEnv[key] == nil {
                launchEnv[key] = value
            }
        }
        let launchPrep = try prepareDataLaunchEnv(launchEnv)
        launchEnv = launchPrep.env
        dataLaunchTempRoot = launchPrep.tempRoot
        session = try startSession(appPath: app, id: id,
                                   hidden: !visible,
                                   dylib: dylib,
                                   activationDebug: activationDebug,
                                   tracking: !arguments.contains("--no-track"),
                                   pixelRule: !arguments.contains("--no-pixel"),
                                   extraEnv: launchEnv,
                                   config: dataSpec?.config ?? [:],
                                   appArgs: launchArgs,
                                   shelfText: option("--shelf-text"),
                                   settingsQa: settingsQa,
                                   slot: slot)
        started = true
    } else if slot != nil {
        session = try loadSession(nil, slot: slot)
    } else {
        throw fail("scenario needs --app or --session")
    }
    guard let session else { throw fail("no session") }

    // Fail closed on every throw path after a session exists: a
    // timed-out command must release the app and its slot lock instead
    // of leaking the session into later runs. Success paths exit()
    // below after their explicit stopSession, bypassing this defer.
    defer {
        if started { _ = try? stopSession(session, quiet: true) }
        if let root = dataLaunchTempRoot {
            try? FileManager.default.removeItem(atPath: root)
        }
    }

    if name == "data" {
        guard let dataPath = dataScenarioPath, let spec = dataSpec else {
            throw fail("data scenario needs --data-scenario <path>")
        }
        let dataRunner = VSRunner(session: session, settingsQa: spec.settingsQa)
        _ = try runDataScenario(atPath: dataPath, runner: dataRunner)
        let pass = dataRunner.checks.filter { $0.ok }.count
        let failCount = dataRunner.checks.count - pass
        let ok = failCount == 0 && !dataRunner.checks.isEmpty
        let summary: [String: Any] = [
            "ok": ok,
            "scenario": spec.name,
            "session": session.runDir,
            "slot": session.slot,
            "pid": session.pid,
            "pass": pass,
            "fail": failCount,
            "checks": dataRunner.checks.map { $0.object },
            "setup_direct": scenarioSetupDirect[spec.name] ?? [],
        ]
        printJSON(summary)
        if started { _ = try? stopSession(session, quiet: true) }
        if let root = dataLaunchTempRoot {
            try? FileManager.default.removeItem(atPath: root)
        }
        if expectFail {
            let failed = dataRunner.checks.filter { !$0.ok }.map { $0.id }
            let missing = expectFailTargets.filter { !failed.contains($0) }
            let unexpected = failed.filter { !expectFailTargets.contains($0) }
            if !missing.isEmpty || !unexpected.isEmpty {
                printJSON(["ok": false, "error": "expect-fail mismatch",
                           "targets": expectFailTargets, "failed": failed,
                           "missing": missing, "unexpected": unexpected,
                           "session": session.runDir])
                exit(2)
            }
            exit(0)
        }
        exit(ok ? 0 : 1)
    }

    if name == "chain" {
        let order = ["hidden-flow", "reg027", "reg076", "menu-settings"]
        var summaries: [[String: Any]] = []
        var totalPass = 0, totalFail = 0
        for scenario in order {
            let runner = VSRunner(session: session, settingsQa: settingsQa)
            // Close Settings, park the virtual pointer, and (on the shipped non-QA path) put
            // another app back in front before the next real-path scenario.
            runner.prepareForNextChainedScenario()
            _ = scenarioNamed(scenario, runner)
            let required = declaredPaths(scenario)
            let missing = required.subtracting(runner.paths)
            runner.check("declared_paths_exercised", missing.isEmpty,
                         ["missing": missing.map { $0.rawValue },
                          "exercised": runner.paths.map { $0.rawValue }.sorted()])
            let pass = runner.checks.filter { $0.ok }.count
            let failCount = runner.checks.count - pass
            totalPass += pass
            totalFail += failCount
            summaries.append(["scenario": scenario, "pass": pass, "fail": failCount,
                              "checks": runner.checks.map { $0.object }])
        }
        printJSON(["ok": totalFail == 0, "scenario": "chain", "session": session.runDir,
                   "slot": session.slot,
                   "pass": totalPass, "fail": totalFail, "scenarios": summaries,
                   "setup_direct": scenarioSetupDirect])
        if started { _ = try? stopSession(session, quiet: true) }
        if expectFail { exit(totalFail == 0 ? 1 : 0) }
        exit(totalFail == 0 ? 0 : 1)
    }

    let runner = VSRunner(session: session, settingsQa: settingsQa)
    let known = scenarioNamed(name, runner)
    if !known { throw fail("unknown scenario: \(name)") }

    let required = declaredPaths(name)
    let missing = required.subtracting(runner.paths)
    runner.check("declared_paths_exercised", missing.isEmpty,
                 ["missing": missing.map { $0.rawValue },
                  "exercised": runner.paths.map { $0.rawValue }.sorted()])
    let pass = runner.checks.filter { $0.ok }.count
    let failCount = runner.checks.count - pass
    let ok = failCount == 0 && !runner.checks.isEmpty
    let summary: [String: Any] = [
        "ok": ok,
        "scenario": name,
        "session": session.runDir,
        "slot": session.slot,
        "pid": session.pid,
        "pass": pass,
        "fail": failCount,
        "checks": runner.checks.map { $0.object },
        "setup_direct": scenarioSetupDirect[name] ?? [],
    ]
    printJSON(summary)
    if started { _ = try? stopSession(session, quiet: true) }
    if expectFail {
        let failed = runner.checks.filter { !$0.ok }.map { $0.id }
        let missing = expectFailTargets.filter { !failed.contains($0) }
        let unexpected = failed.filter { !expectFailTargets.contains($0) }
        if !missing.isEmpty || !unexpected.isEmpty {
            printJSON(["ok": false, "error": "expect-fail mismatch",
                       "targets": expectFailTargets, "failed": failed,
                       "missing": missing, "unexpected": unexpected,
                       "session": session.runDir])
            exit(2)
        }
        exit(0)
    }
    exit(ok ? 0 : 1)
}

do {
    try scenarioCLI()
} catch {
    printJSON(["ok": false, "error": "\(error)"])
    exit(1)
}
