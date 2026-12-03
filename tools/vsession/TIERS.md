# Virtual-session tier map (#85)

Three tiers, deliberately not interchangeable:

| Tier | Input | Window/occlusion | Use |
|---|---|---|---|
| **hidden** | tagged events to the test pid, virtual cursor | below wallpaper, `occlusionState` override | default certification while the user is present |
| **visible** | same virtual cursor, real window levels/occlusion | test app above the wallpaper | fidelity reference and visible oracle, only in an away window (`HIDIdleTime > 600 s`) |
| **real** | real HID cursor/keys, Accessibility permission | real | calibration, REG-154, OS-owned paths, only in an away window |

## Phase B primitives

| Primitive | Hidden tier | Visible/real tier | Reason |
|---|---|---|---|
| Settings page scroll | **not certified** | visible + real | Routed scroll events reach the Settings window (`raw_to_local` type 22), but the Memory page has only ~4 pt of overflow and the hidden gear-path page offset stayed 0; direct-menu capture changes were not a stable observable. Keep the `settings-scroll` scenario as a probe, not a gate. |
| Right-click / context menus | **not certified** | visible + real | A right-click reaches the Rune panel (`buttons=2` in the trace), but no popup window or menu appears and the Shelf item is unchanged. Rune's `PopupMenu` / AppKit menu tracking needs the active/key menu session; hidden virtual focus is not enough. |
| Text input / IME | **not applicable** | not applicable | Glance has no editable text surface in the notch or Settings (labels are `NSTextField` labels); the only text path is the system `Cmd+V` Shelf paste. IME composition is not exercised by the product. |
| In-app drag (Shelf tile out) | **real only** | visible + real | Starts a native `NSDraggingSession` owned by the source; injected mouse events cannot own the session or supply a real drop target. |
| Finder → Shelf file drag | **real only** | real | The drag session belongs to Finder (another process); the hidden dylib has no source session and must not synthesize another app's `NSDraggingInfo`. `drop.rs` is the receiver. |
| Global hotkey (`Cmd+V` Shelf paste) | **real only** | real | Registered with Carbon `RegisterEventHotKey` through `RuneShelfPasteShortcut` (`crates/glance-ui/src/hotkey.rs`); the system owns dispatch and the hidden virtual-focus model never sees it. |

## Covered in hidden + visible + real

Hover→gear, menu→Settings, Tab/Esc, sidebar hover, Settings toggle/persistence, activation,
and the REG-154 cold-open click. Hidden runs use the typed scenarios; visible uses the same
scenarios with `--visible` and `scripts/vsession-fidelity.sh`; real uses
`scripts/gate-settings.sh --real-input` (real cursor + Accessibility), REG-154 on `453e07b`.

## Not silently accepted

Hidden-only all-vs-minimal is `scripts/vsession-hidden-consistency.sh`; it is **not** fidelity.
The fidelity guard is `scripts/vsession-fidelity.sh` (visible minimal reference vs hidden full
candidate), which requires an away window. Timing that differs between visible and hidden is
reported there and remains a visible/real-tier assertion; hidden keeps functional parity.
