# Glance Grand Architecture Audit — Shared Brief (read this first, fully)

You are one of 13 auditors. Each auditor owns one area. Together you cover every corner of the Glance codebase. The lead engineer will merge your reports into one architecture plan, so **your report is the only thing that survives**. Anything you saw but did not write down is lost.

## 1. The product

Glance is a macOS notch utility written in Rust (objc2 bindings to AppKit and Core Animation), shipped as an ad-hoc-signed arm64 app.

- **Compact notch:** media (artwork, synth bars, progress) and battery, drawn natively with Core Animation.
- **Expanded notch:** opens on hover after a delay. It has the **Now** tab (music card and calendar strip) and the **Shelf** (file and text tiles, AirDrop column, multi-select, drag in/out, Quick Look, paste). It is drawn by **Rune**, our own GPU UI framework (Metal through a forked wgpu/winit), in crate `glance-ui`. Rune is pinned at `81a476506c1b367ae6b24a5d32f8b6a06e51971f`. A local checkout is at `~/.cargo/git/checkouts/rune-bbfe5f2e091d7bf2/81a4765/`.
- **Settings window:** native AppKit, with 3 pages (General, Media & Calendar, Memory & Performance) and 16 controls. The Memory page uses `procwatch` (from the Rune repo) for live telemetry.
- **Background services:** media (MediaRemote adapter in `vendor/`, browser media, system audio activity), calendar (EventKit), battery, tray icon, global hotkey, full-screen detection, multi-display, sleep/wake, and dormancy (deep/warm dormant states that free memory).
- **Test harness:** `tools/vsession` (about 49k lines) is a virtual input session (an injected dylib that gives test builds their own cursor and focus) plus a release gate (`scripts/verify-release-gate.sh` and others) that certifies memory, latency and behaviour.

Repo: `/home/tristan/dev/glance`. Branch `main` is at `02629e6` (v1.3.3, released 2026-12-05). Layout:

| Path | Lines |
|---|---|
| `crates/glance-core` | about 19k src, plus large tests |
| `crates/glance-macos` | about 24.6k src |
| `crates/glance-app` | about 8.9k src; `main.rs` alone is 7,279 |
| `crates/glance-ui` | about 5.8k src |
| `crates/glance-e2e` | about 1.3k src |
| `tools/vsession` | about 49k |
| `scripts` | about 6.5k |
| `docs/` | `docs/adr` (5 ADRs), `docs/regressions.md` (157-entry ledger), many gate dump `.txt` files |

## 2. Why this audit exists (the user's words, condensed)

v1.3.3 is good, but the user found a Settings bug within minutes of daily use. The **General page was clipped right after "Deep Dormant Timeout"**: the "Animation Speed" row and the whole "Privacy & System" section were not drawn, leaving an empty gap of about 40% of the height. It is intermittent, and nothing in `Glance.log` records Settings at all.

The user's conclusion: *"if a bug is found that easily, there must be tons of hidden bugs. These teeny problems signal bad architecture, design and approach. Maybe we rushed things, resulting in a badly designed system."* They asked whether the software is written in its most efficient form, or whether we should have a properly designed foundation (an internal framework or layer) so there is less to maintain and fewer ways to be wrong.

**The user's target: a 100x better architecture and efficiency, meaning performance, reliability, scalability (adding features cheaply and safely) and maintainability.** Take that seriously. Look for step changes (removing whole classes of bugs, collapsing thousands of lines, making invariants structural), not polish.

## 3. Evidence the lead has already measured (use it, extend it, check it)

- **Settings:** `settings_window*` is 10,793 lines for 3 pages and 16 controls, about 670 lines per control.
  - Each control is wired by hand in about 6 places: create the control, `set_identifier`, `setting_row` (label strings written twice), `focus_chain.push`, a `rule` divider, plus a selector callback and a config write.
  - The code has 278 `unsafe`, 87 `msg_send`, and 95 `Cell`/`RefCell` state cells.
  - It mixes three layout systems: manual frames, autoresizing masks and Auto Layout. There are about 15 forced `layoutSubtreeIfNeeded` calls.
  - Each pane's scroll view copies `anchor_scroll.frame()` when it is built (`settings_window.rs:3046`) and then keeps that offset through autoresizing.
  - A comment at `settings_window.rs:3466` admits that staged layout "can leave the window at the content view's fitting height", and the size is re-pinned only on first show.
  - Several of these tricks exist to meet millisecond timing ceilings.
- **Test hooks in shipping code:** 65 distinct `GLANCE_*` env vars, and about 500 references to `gate::`, `qa_`, `trace_mark` and `live_e2e` in product source.
- **Commit history:** 513 commits, 150 of them `fix`. By scope: vsession 37, settings 24, media 9, compact 9, shelf 6, calendar 4. The Settings fixes are mostly symptoms: focus rings ×5, memory ×6, click forwarding, repaint, panics.
- `docs/regressions.md` holds 157 regression guards. They are added after each bug; no class of bug is removed.
- There is no `GLOSSARY.md`, although `AGENTS.md` refers to one.
- **Certified memory (v1.3.2, unchanged in v1.3.3):**
  - Deep dormant 11.91 MB, compact 18.72, expanded 28.24, Settings 26.33 open / 22.72 closed.
  - Startup high-water 66.58 MB.
  - Live hover peaks 124–133 MB, about 45–55 MB of which is AGX/IOGPU driver memory for each live Metal device.
  - About 50 MB long-session floor from malloc fragmentation caused by Metal device re-creation (#63, #64).
  - Native Core Animation notch prototype (#65): 16.4 MB peak, 120 fps, 0 dropped frames.
  - The v1.4.0 plan (#67, tickets #68–#78) replaces Rune with a native notch, estimated at 5–7k "bare" lines.
- **Timing:**
  - Reveal latency warm p50 103.8 ms, of which 100 ms is the intentional `hover_delay`.
  - Settings media first switch about 12–17 ms with 1–2 dropped frames; idle CPU 0.02–0.18 %.
  - Approved ceilings, which are never loosened without the user: Settings media first switch ≤17 ms and ≤1 drop; Preview ≤18 ms and ≤3 drops; Settings memory 28 MB open / 24.4 MB closed / 0 MB graphics; deep 18 / warm 22 / compact 30 / expanded 46 MB.

## 4. How to think

Find **classes of bugs and their design causes**, not individual bugs. For every problem, ask why the design lets this be possible, and what design would make it impossible or structurally caught.

Use this vocabulary:
- **Module:** anything with an interface and an implementation.
- **Interface:** everything a caller must know, including invariants, ordering and performance.
- **Depth:** behaviour per unit of interface.
- **Seam:** where behaviour can be swapped without editing.
- **Leverage** is what callers gain from depth; **locality** is what maintainers gain.
- **Deletion test:** if you deleted this module, would complexity vanish (it was a pass-through) or reappear in N callers (it earns its keep)?

Look hard for:
1. **Hand-maintained invariants:** things that must be kept in sync in N places, such as registries, focus chains, identifiers, labels, enum↔string maps, config fields↔UI↔persistence↔telemetry. One missed spot is a bug.
2. **State duplication and stale state:** the same truth stored in more than one place, caches without an invalidation story, `Cell`/`RefCell` flags, "first_show"-style booleans, implicit ordering between calls.
3. **Mixed paradigms:** more than one way to do the same thing (layout, threading, messaging, error handling, timers, logging).
4. **Test and gate modes inside the product:** env-var branches, QA hooks, trace marks. Is the shipped code the tested code?
5. **Performance hacks that buy milliseconds with fragility.** Are they still needed? What would a correct-by-construction design cost?
6. **Shallow modules and god files:** big interfaces, pass-throughs, 5k-line files that mix concerns.
7. **Missing seams:** logic that can only be tested through the real OS, real windows or real input.
8. **Unsafe, FFI, ObjC lifetimes, threading, panics and error swallowing.**
9. **Observability gaps:** could a user's bug report be diagnosed from the logs?
10. **What a "properly designed foundation" would look like for this area:** a declarative description plus one deep module that turns it into the real thing. Estimate what it would delete.

Correlate with history:
- Use `git log --oneline -- <path>`, `git log --format='%h %s' | grep -i fix`, `git show <hash>` and `git log -S'<symbol>'`.
- Check `gh issue list --repo heyimteee/glance --state all` and `gh issue view N --repo heyimteee/glance` (read-only).
- Where did bugs cluster, and what design property links them?

Be blunt. Don't defend the existing code and don't soften findings. Equally, **no generic advice** ("add more tests", "improve docs", "consider refactoring"). Every recommendation must be specific to this code, with file:line, and must say what exactly changes and what it deletes.

## 5. Hard rules (non-negotiable)

- **AUDIT ONLY.** Do not edit, create or delete any file in `/home/tristan/dev/glance` or anywhere else, except your own report file and an optional appendix folder named after your report (for example `03-core-appendix/`) inside `/home/tristan/dev/glance-v13-work/audit/grand-2026-12/`.
- **No git state changes:** no checkout, switch, stash, commit, branch, reset, pull, fetch or worktree. Read-only git (`log`, `show`, `diff`, `blame`, `grep`, `ls-files`) is fine. Other auditors read the same checkout at the same time.
- **No builds or test runs:** no `cargo build`, `test`, `check` or `clippy`. This is a static audit and 13 agents share one machine. `cargo metadata --offline` and `cargo tree --offline` are allowed if they work; don't fight them if they fail.
- **No `ssh`.** Never touch the user's Mac.
- **No writes to GitHub.** `gh` is read-only: `issue list`, `issue view`, `pr list`, `pr view`.
- Don't implement anything. Target-design sketches (pseudo-Rust interfaces, data shapes, diagrams) belong **inside your report only**.

## 6. Evidence standard

- Every finding cites evidence: `path:line` (repo-relative), a commit hash, an issue number, or a command with its output.
- Label every claim as one of:
  - **MEASURED**: you counted or grepped it; show the command or the count.
  - **READ**: you read the code and it says so.
  - **INFERRED**: a reasoned conclusion from read code.
  - **SPECULATIVE**: plausible, but unverified.
- **Read every file in your scope completely.** Don't sample. If you truly cannot finish a file, say so in the coverage table, with the line ranges you did read.
- Estimate effects in numbers wherever you can: lines deletable, state cells removed, hand-maintained sync points removed, bug classes eliminated, MB or ms expected. Mark these as estimates and show the reasoning.

## 7. Report template (use these headings, in this order)

```
# <NN> — <Area> audit
Auditor scope: <paths>.  Commit: 02629e6.

## 0. Executive summary
- Verdict on this area's design in 3–5 sentences (be blunt).
- Top 10 findings, one line each, with severity P0–P3.
- The single highest-leverage change for this area.

## 1. Map of the area
Modules/files, responsibilities, the real data and control flow (who calls whom, which threads,
which state lives where). Include a small ASCII diagram.

## 2. Findings
For each finding (number them <NN>-F1, <NN>-F2, ...):
- Title, severity (P0 = user-visible breakage/data loss/crash/safety; P1 = likely bug class or
  major maintenance cost; P2 = real but contained; P3 = cleanup)
- Evidence (file:line, commands, commits, issues), labeled MEASURED/READ/INFERRED/SPECULATIVE
- Bug class it produces, plus known bugs from history that belong to that class (commit/issue)
- Root design cause
- Blast radius
- Target design (concrete; interfaces/data shapes as sketches)
- Estimated effect (numbers) and migration risk
- How to verify the fix (what test/invariant/measurement proves it)

## 3. Hand-maintained invariants inventory
Table: invariant | places that must agree (file:line each) | what breaks when they don't | how to make it structural.

## 4. State inventory
Table: piece of state | owner | where duplicated/derived | invalidation story | risk.

## 5. Performance & memory notes for this area
Hot paths, allocations, timers/wakes, threads, ObjC/CF lifetimes, anything that costs MB or ms.

## 6. Testability & observability
What can be tested without the real OS today, what cannot, what seam is missing.
What a user bug report in this area would let us diagnose from logs today.

## 7. Target architecture for this area
The properly designed foundation: what the declarative description / deep module looks like,
what it replaces, before/after line and complexity estimates, and an incremental migration path
that keeps the app shippable at every step.

## 8. Cross-area observations
Things you noticed outside your scope (one line each with file:line) for the auditor who owns it.

## 9. Open questions for the user / lead
Decisions only a human can make.

## 10. Coverage table
Every file in scope | lines | read fully? (yes / partial: ranges).
```

There is no length limit. A thorough report for a big area will run to 800–2,000+ lines of markdown. Depth and evidence matter more than prose. Write in plain, direct English.
