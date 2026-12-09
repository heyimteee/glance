# Virtual-session tier map (#85)

Three tiers, deliberately not interchangeable:

| Tier | Input | Window/occlusion | Use |
|---|---|---|---|
| **hidden** | tagged events to the test pid, virtual cursor | below wallpaper, `occlusionState` override | default certification while the user is present |
| **visible** | same virtual cursor, real window levels/occlusion | test app above the wallpaper | fidelity reference and visible oracle; manual and user-approved (`--user-approved-away <token>`, 30 s quiet + guard) |
| **real** | real HID cursor/keys, Accessibility permission | real | calibration, ten real-cursor rounds, OS-owned paths; manual/user-approved, never auto-started; the repo-owned peer (`com.heyimteee.glance.dev.peer`) is the only other app activated |

## Phase B primitives

| Primitive | Hidden tier | Visible/real tier | Reason |
|---|---|---|---|
| Settings page scroll | **hidden** (fixed 9/9 ×3; REG-076 canary 8/9 ×3) | visible + real | After #92 the default 720×620 window fits the General page (559 pt in a 564 pt clip), so the fixed build proves the page shell has no scroll range; the routed wheel event still hits the shell. A stale copied scroll frame (#106) makes General overflow and the same wheel moves it 0→20 pt. The REG-076 canary keeps its old 500 pt default, still overflows, and fails `page_scroll_moves_page` the same 3×. Negative is the canary, not the offset size. |
| Settings interaction matrix (11 scenarios) | **hidden** (dylib injection, below-wallpaper window, WindowServer frontmost + on-screen-window guard) | pixels/sidebar-live only, explicit approval | #148: `scripts/settings-interaction-matrix.sh` runs `settings_interaction_live --scenario all` under `vpointer.dylib`; the binary refuses without the hidden dylib and fails on any test-owned on-screen window or activation. The visible pixel scenarios are excluded from the matrix and need `GLANCE_SETTINGS_VISIBLE=1` plus approval. |
| Settings memory | **measured, deferred** | **visible certifies** | The below-wallpaper window floor and occlusion override make absolute hidden RSS not comparable to the visible ceilings. The hidden result keeps every `target7` line as `memory_deferred`; the comparison and calibration report the measured offset with `certified=false`. `scripts/vsession-memory-overhead.py` and `docs/HIDDEN-MEMORY.md` record the method; ADR 0006 section 5 is the contract. |
| Right-click / context menus | **real only** | visible + real | The Settings window and notch have no right-click handler. The Shelf tile does have a Rune `PopupMenu` on secondary press (`crates/glance-ui/src/shelf.rs` `on_secondary_press`), but hidden injection reaches the panel (`buttons=2`) without opening the popup or changing the item; AppKit menu tracking stays in the real tier. |
| Text input / IME | **not applicable** | not applicable | Glance has no editable text surface in the notch or Settings; the fields are `NSTextField` labels (`crates/glance-macos/src/settings_window/views.rs`). The only text path is the `Cmd+V` Shelf paste; IME composition is not exercised by the product. |
| In-app drag (Shelf tile out) | **real only** | visible + real | Starts a native `NSDraggingSession` owned by the source; injected mouse events cannot own the session or supply a real drop target. |
| Finder → Shelf file drag | **real only** | real | The drag session belongs to Finder (another process); the hidden dylib has no source session and must not synthesize another app's `NSDraggingInfo`. `drop.rs` is the receiver. |
| Global hotkey (`Cmd+V` Shelf paste) | **hidden emulation** (fixed 8/8 ×3; leak 7/8, not-registered 6/8 ×3) | real Carbon tier | The dylib interposes `RegisterEventHotKey`/`UnregisterEventHotKey`, never calls the real Carbon registration, records the target/id, and delivers `kEventHotKeyPressed/Released` for a tagged matching key. A private pasteboard stages the Shelf item. The leak canary (`GLANCE_VHOTKEYLEAK=1`, REG-047 class) and the not-registered canary (`GLANCE_VHOTKEY=0`) fail. The real tier must still verify the OS registration itself. |

## Covered in hidden + visible + real

Hover→gear, menu→Settings, Tab/Esc, sidebar hover, Settings toggle/persistence, activation,
Settings scroll and the Shelf ⌘V hotkey are covered in hidden. Visible uses the same scenarios
with `--visible` and `scripts/vsession-fidelity.sh`; real uses
`scripts/gate-settings.sh --real-input` (real cursor + Accessibility) using the repo-owned
peer as the other app. The old-build REG-154 rounds are retired (FAST-135); the away run also
validates the virtual `other_front` same-level tie against the real peer.
Every run records the front app that is already present as its baseline; no harness script
launches, activates or steers a user app. Front identity is compared by pid+bundle, not by a
formatted display string. User-caused changes (HID input reset) are recorded; harness-caused
changes, or any activation of the test build/peer, fail. `scripts/verify-release-gate.sh` runs the hidden gate + 10-chain soak-lite for a plain
`--final`; `--final --visible-only` proves that hidden tier from stored verdicts and runs the
visible memory stages instead of repeating it.

## Not silently accepted

Hidden-only all-vs-minimal is `scripts/vsession-hidden-consistency.sh`; it is **not** fidelity.
The fidelity guard is `scripts/vsession-fidelity.sh` (visible minimal reference vs hidden full
candidate), which requires an away window. Timing that differs between visible and hidden is
reported there and remains a visible/real-tier assertion; hidden keeps functional parity.
