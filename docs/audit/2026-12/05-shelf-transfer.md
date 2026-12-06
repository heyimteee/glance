# 05 — Shelf & file/data-transfer audit
Auditor scope: `crates/glance-core/src/{shelf.rs, drop.rs, drop_payload.rs, share.rs}`, `crates/glance-macos/src/{shelf.rs, drop.rs, pasteboard.rs, airdrop.rs, quicklook.rs}`, `crates/glance-ui/src/shelf.rs`, and every Shelf/drop/share/paste/QuickLook/AirDrop test in `crates/glance-core/tests`, `crates/glance-macos/tests`, `crates/glance-ui/tests`, plus the app wiring in `crates/glance-app/src/main.rs`. Commit: `02629e6`.

Read-only audit. No repo edits, no git state changes, no builds, no ssh.

---

## 0. Executive summary

The Shelf is a 16-item list with four visible tiles, and it has been implemented as **four storage systems, five outbound policies, three drop-hover producers and two drag-in implementations**. The pure core (`glance-core/src/shelf.rs`, 2,392 lines, 120 public functions, 17 `on_*` mutation methods) is well tested and genuinely OS-free, and the shared drop geometry (`DropLayout`) is the best-designed piece in the area. Everything around it — file lifetime, cache GC, move tracking, drag-in, drag-out, sharing, Quick Look, diagnostics — is coordinated by convention between `main.rs`, a shelf worker thread, a global `DropCache` mutex, and five AppKit adapters, with no single owner. That is why the nine recent Shelf fixes are **cleanup and boundary bugs** (temp files on partial failure, TIFF extension, hit-test drift, repeated-paste no-op, plain-click collapse, friendly names), not model bugs: the model is fine; the lifetime is not.

The user's data is at risk in three concrete ways. A corrupt or partially validated `shelf.json` makes the next save delete every pasted image and promised file, because cache GC runs from the in-memory list *before* the asynchronous save that would make that list durable (`main.rs:1834-1841`). A staged file on an unmounted volume — or any path Glance cannot `stat` — is indistinguishable from a deleted file and is pruned permanently at startup (`glance-macos/src/shelf.rs:188-236`). And drag-out of a file that moved after staging is broken, because only drag ignores the bookmark that copy, reveal, AirDrop and Quick Look all resolve (`glance-ui/src/shelf.rs:151`).

**Top 10 findings**

1. **P1** — `DropCache` GC is driven by the in-memory Shelf and runs **before** the async save; a corrupt/partial recovery (or any load that loses entries without the user removing them) deletes the only copy of pasted images/promises on the next mutation (05-F1).
2. **P1** — Offline/unreadable ≠ deleted: startup validation prunes references to unmounted volumes and TCC-denied paths, then rewrites `shelf.json` (`glance-macos/src/shelf.rs:188-248`); this is the same class as the "recovered to empty" path (05-F2).
3. **P1** — Two unsynchronized writers own `shelf.json`: the startup validation thread and the shelf worker; the startup writer can clobber a newer save (05-F3).
4. **P1** — Five outbound actions use five different path/bookmark policies; moved-file drag-out is broken, AirDrop exposes the content-hash name for pasted images, and copy/reveal/preview failures are silent (05-F4).
5. **P1** — The `NSFilePromiseReceiver` reader block has no `catch_unwind`; a panic in the sink unwinds across the Objective-C boundary. Abandoned promise batches also leak `.pending-` directories (05-F5).
6. **P1** — The shipping drag-in view has no automated test, the headless tests drive `on_drop_*` handlers the overlay never receives, and winit's window delegate is a **second registered drag destination** that can silently swallow a drop (05-F6).
7. **P1** — The whole area writes zero diagnostic lines. Corrupt recovery, pruned entries, save failures, share failures and copy failures leave no evidence (`grep diag::log`: 0 in scope; two `eprintln!`) (05-F7).
8. **P1** — A 16-file drop emits 17 full-document saves and ~1,300 main-thread file syscalls (`retain_cached_paths` + `retain_exported_paths` per prepared item); deep dormant then joins a worker that must drain that queue (05-F8).
9. **P1** — 17 mutation methods, 8 `SaveShelf` sites and 3 near-duplicate staging routines already disagree: paste selects/highlights the new item, drop does not; pasted images get a friendly title, drag-dropped images get the cache hash (05-F9).
10. **P2** — Drop-hover truth has two live producers (native view, passive edge monitor) plus the unwired Rune handlers, with producer-side dedupe; a queued `DragLeftNotch` or a core reset can leave the shelf highlight stuck off or on (05-F10). The close fence is one ownerless boolean that almost nothing resets (05-F11).

**Single highest-leverage change:** give the payload a lifetime owner. One `ShelfStorage` module (single writer thread, explicit retention leases, atomic save with a backup and a generation, Trash/quarantine instead of unlink, one `resolve_outbound` used by drag/copy/share/reveal/preview) plus one `ShelfStore::apply(ShelfCommand)` reducer and a `ShelfView` snapshot for the UI. That deletes the data-loss classes (05-F1–F3), the per-action divergence (05-F4), the save storm (05-F8), and a large share of the invariant bookkeeping (05-F9) in one move.

---

## 1. Map of the area

### 1.1 Files and responsibilities

| File | Lines | Responsibility |
|---|---:|---|
| `glance-core/src/shelf.rs` | 2,392 | `ShelfEntry`/`ShelfFile`/`ShelfText`, category taxonomy, deterministic FNV ids, path normalization, base64, atomic `shelf.json` store + startup validation policy, thumbnail image type + box downscaler + 16-entry LRU, `ShelfSelection`, `ShelfState` (items, page, thumbnails, highlights, revision), 17 `on_*` reducers |
| `glance-core/src/drop.rs` | 277 | `DropZone`/`DropTarget`/`DropLayout` (shared canvas geometry) and the single pointer-driven `DropState` (+rejection) |
| `glance-core/src/drop_payload.rs` | 845 | Pasteboard type classification, PNG/TIFF header probing limits, `DropCache` (32 entries / 256 MiB, retained vs transient, content-addressed images, share-pending, one-time disk sweep) |
| `glance-core/src/share.rs` | 259 | AirDrop/System Share FSM: session id fence, cancel-on-supersede, outcomes, item dedupe |
| `glance-macos/src/shelf.rs` | 614 | Security-scoped bookmark create/resolve + RAII `SecurityScopedAccess`, startup validation, Finder reveal, `QLThumbnailGenerator` → 96×96 RGBA8, `ShelfAdapter` worker thread (bookmark, thumbnail, save) |
| `glance-macos/src/drop.rs` | 833 | `GlanceOverlayDropView` (a second drag destination above Rune), pasteboard classification, file/promise/image materialization, promise batch, app-owned export hard links, drop-cache lifecycle helpers |
| `glance-macos/src/pasteboard.rs` | 598 | General-pasteboard `Cmd+C`/`Cmd+V`: file URLs, PNG/TIFF, text; TIFF→PNG via ImageIO; private test boards |
| `glance-macos/src/airdrop.rs` | 843 | Lazy `NSSharingService`/`NSSharingServicePicker` controller, delegate, centered 1×1 host window, security-scoped URL guards, 157-line live-verification helper |
| `glance-macos/src/quicklook.rs` | 641 | `QLPreviewPanel` controller, data source/delegate, security-scoped file URLs, private temp `.txt` pages, panel setting save/restore, focus handoff |
| `glance-ui/src/shelf.rs` | 1,106 | Rune tray/AirDrop column, tiles, header/paging, selection rendering, drag-out payload construction, context menu, *(not wired on the overlay)* `on_drop_*` handlers |
| `glance-app/src/main.rs` | 7,279 total | Command sink: startup loader thread, `ShelfAdapter` slot, paste read, copy write, preview, SaveShelf + cache GC, share, quit teardown (shelf-related regions 1458-1915, 2089-2180) |
| `glance-core/src/machine.rs` | 2,609 total | 30 Shelf/drop/share event arms (28 in the main match at 721-804 plus the two drag-wake arms at 648-649); tab/keyboard-mode policy; `close_fenced`; drop wake; share fence |
| `glance-core/src/platform.rs` | 733 total | 30 shelf/drop/share `PlatformEvent`s, 9 shelf `PlatformCommand`s, `ShelfClipboardItem` |

Measurements (MEASURED, `wc -l` / `grep -c`): area source **8,408 lines**; area tests **9,774 lines**; `unsafe` occurrences in macOS adapters 114; `msg_send` 38; 120 public functions in core `shelf.rs`; 17 `on_*` reducers; 8 `PlatformCommand::SaveShelf` emission sites; 0 `diag::log` calls.

### 1.2 The data model

```
ShelfEntry = File(ShelfFile) | Text(ShelfText)          // untagged serde: "path" => File, "text" => Text

ShelfFile {
  id: 16 hex (FNV-1a of normalized path; kept across moves)     // Rune element key + cache key + export dir
  display_name: String                                          // real file name
  path: PathBuf                                                 // normalized, later canonicalized
  bookmark_b64: Option<String>                                  // security-scoped NSURL bookmark bytes
  file_size, category, extension, is_dir
  display_name_override: Option<String>                         // only pasted images: "Screenshot"/"Pasted Image"
  export_path: Option<PathBuf>                                  // only pasted images: Drop Cache/Exports/<id>/<name>
  added_epoch_secs
}
ShelfText { id: FNV-1a(text), display_name: first line (<=48 chars), text <=64 KiB, char_count, added_epoch_secs }
```

- **Identity** is the path (lexically normalized) for files and exact text for snippets. `id` is a derived key, persisted and deliberately *not* recomputed when metadata resolves a move (`shelf.rs:243-268`). Text ids are recomputed and repaired on load (`shelf.rs:326-336`, `517-536`).
- **Ordering** is the `Vec` order, newest first. Staging prepends; paste/drop set page 0; the 16-item cap truncates the tail (`shelf.rs:764-820`).
- **Pagination** is derived: 4 items per page (`SHELF_PAGE_SIZE`, `shelf.rs:23`), `page` clamped on every structural mutation.
- **Selection** is ephemeral and richer than a set: ordered ids + anchor (may be live but unselected) + lead (always selected) (`shelf.rs:1332-1444`). Never persisted.
- **Persistence** is one pretty-printed `shelf.json` with a `version` field that is written but never read (`shelf.rs:72`, `1012-1016`). No backup, no generation, no lock.
- **Thumbnails** are CPU RGBA8 ≤96×96 (≤36 KiB), 16-entry LRU ≤576 KiB, plus a parallel GPU `Pixels` mirror in the UI (`notch_shell.rs:86-88`), flushed on deep dormant with an epoch fence.

### 1.3 Files on disk and their lifetimes

| Location | Created by | Owner | Deleted by | Can the user lose the only copy? |
|---|---|---|---|---|
| Original staged file | the user | the user | never by Glance | No (reference only) |
| `Drop Cache/NNNN-name.ext` (promise moved, or image bytes) | `DropCache::materialize_*` | Glance | `retain_only` when the Shelf no longer references it; `release_share_pending` for transient; `remove` on failed batch | **Yes** — pasted images and promised files exist only here |
| `Drop Cache/Exports/<id>/<Friendly>.<ext>` | `export_shelf_file` | Glance | `retain_exported_paths` when the id is gone | No (hard link; bytes shared with cache) |
| `Drop Cache/.pending-<pid>-<seq>/` | promise batch | Glance | batch completion; else first `DropCache::prepare` of the **next process** | n/a |
| `shelf.json` | `ShelfStore::save` | Glance | overwritten atomically; no backup | Yes (all staged references + text) |
| `$TMPDIR/glance-shelf-preview-*.txt` | Quick Look text | Glance | panel close; **not** on crash | n/a (privacy) |
| `/tmp/rune-drops/…` | Rune's normal-window drag path | Rune | **never** | n/a on overlays (path not installed) |

`default_drop_cache_path()` (`drop_payload.rs:761-763`) resolves `<DataRoot>/Drop Cache`; `default_shelf_path()` (`shelf.rs:692-696`) resolves `<DataRoot>/shelf.json`. The macOS drop view resolves the cache through `cache_root()` (`glance-macos/src/drop.rs:117-119`), which falls back to `std::env::temp_dir()/glance-drop-cache` if `DataRoot::resolve()` fails — a different root from the persisted shelf, invisible to the user.

### 1.4 Flows

| Flow | Steps and owners |
|---|---|
| **Drag in (file URL)** | Finder → AppKit picks a registered destination on the overlay (Glance's view or winit's window delegate; see 05-F6) → `GlanceOverlayDropView.draggingEntered/Updated` → `target_at_view_point` → `DropLayout::target_at` → `DropSessionChanged` → machine opens Shelf / highlights zone; `performDragOperation` → `readObjectsForClasses(NSURL)` → `DropFilesDropped{Shelf}` → `ShelfState::on_files_dropped` (prepend, page 0, 1 save, `PrepareShelfItem` per file) → shelf worker (metadata, bookmark, export link, QL thumb) → `ShelfItemPrepared` → machine (apply metadata, 1 save) → UI rebuild |
| **Drag in (promise / image)** | `perform` → `.pending-` dir + `NSFilePromiseReceiver` on an `NSOperationQueue` (or an image worker thread) → `DropCache::materialize_file` / `materialize_image_content_addressed` → `DropFilesDropped` → same as above. Rejections → `DropPayloadRejected` → badge. |
| **Drag out** | Tile press → Rune `drag_out` closure → `shelf_drag_item_for_tile` → `DragItem::file(outgoing_path)` / `.text` → Rune `NSDraggingSource` writes `public.file-url` + `public.url` (+ path text fallback) → Finder/apps copy. Copy-only mask. Fence on/off via `SetCloseFence`. |
| **Paste (⌘V)** | Shelf key mode or hover-scoped Carbon hotkey → `ShelfPasteRequested`/`ShelfPasteHotkeyPressed` → `ReadShelfPasteboard` → main thread `read_general_clipboard` (files → image → text) → `ShelfFilesPasted` (reference only) / image worker (`materialize_pasted_image` → `ShelfImagePasted`) / `ShelfTextsPasted` → `ShelfState` staging (prepend, select first, highlight, save) |
| **Text tile** | `ShelfEntry::text` → first-line display name, char count; tile shows glyph + title + "N characters"; drag = plain text; copy = one pasteboard item; Quick Look = temp `.txt` |
| **Delete** | ⌫/⌦ or context-menu Remove → `RemoveShelfSelection`/`RemoveShelfItem` → remove + thumbnail evict + 1 save → main `retain_cached_paths` deletes app-owned cache copies |
| **AirDrop send** | AirDrop column click (all files) / context menu (one) → `ShareState::begin_share` (session id, cancel previous) → `ShareItems` → main `mark_share_pending` → `LazyShareController` resolves bookmarks, `NSSharingServiceNameSendViaAirDrop` or picker → delegate → `ShareCompleted/Cancelled/Failed` → fence release + cache transient release |
| **Quick Look** | Space → `ShelfQuickLookRequested` → clone selected entries → `PreviewShelfItems` → `preview_shelf_entries` (bookmark URL per file, temp `.txt` per text) → `QLPreviewPanel` (nonactivating, level 28) → close via Space/Escape to `handleEvent` or resign-key → cleanup → `ShelfQuickLookClosed{resume_keys}` |

### 1.5 Threads and state locations

```
main thread (Rune run loop)                      shelf worker "glance-shelf"           startup thread "glance-shelf-init"
├─ NotchMachine (shelf/drop/share state)          ├─ PrepareItem: metadata/bookmark      ├─ ShelfStore::load_and_validate
├─ OverlayHandle::update queue                    │   + QL request + export link        │   (bookmark resolve per file)
├─ command sink                                   ├─ RequestThumbnail: QL request        └─ ShelfStore::save  ← second writer
│   ├─ DropCache global mutex (GC, mark, release) ├─ SaveShelf: JSON + fsync
│   ├─ ShelfAdapter.enqueue (mpsc)                └─ Shutdown (join from main on dormant/quit)
│   ├─ LazyShareController (main-only)
│   └─ QLPreviewPanel (main-only)
├─ NSPasteboard reads/writes (main)
├─ GlanceOverlayDropView callbacks (main)         QLThumbnailGenerator XPC completion queues
├─ promise NSOperationQueue (private queue)        └─ returns ShelfThumbnailReady (epoch fenced)
└─ image workers "glance-paste-image"/"glance-drop-image" (one thread per paste/drop)
```

State duplicates: drop truth (core `DropState`, view `drag_active/last_active/last_zone`, Rune handler state); share truth (`ShareState`, native `ActiveNativeSession.session_id`, `DropCache.share_pending`); thumbnails (CPU `ThumbnailCache`, GPU `shelf_pixels`, `requested_thumbnails`); selection (core only, good); fence (`close_fenced` plus share-active OR).

---

## 2. Findings

Evidence convention: line references are to commit `02629e6`; a code citation is **READ**, a `wc`/`grep`/`git` count is **MEASURED**, an estimate or behavioural prediction is **INFERRED**, and the few unverified environmental assumptions are marked **SPECULATIVE** in place (AppKit destination selection in 05-F6, TCC `stat` behaviour in 05-F2).

### 05-F1 — Cache GC is derived from the in-memory Shelf and runs before the durable save, so recovery paths delete the only copy of pasted content — **P1 (data loss)**

**Evidence**

- `DropCache::retain_only` deletes every `Retained` cache file not in the keep list (`drop_payload.rs:563-570`); `remove_index` unlinks immediately (`642-648`).
- `PlatformCommand::SaveShelf` computes the keep list from the current items and calls `retain_cached_paths` + `retain_exported_paths` **before** it queues `adapter.save_items(items)` (`main.rs:1826-1843`). The save is asynchronous (`glance-macos/src/shelf.rs:474-480`, `596-602`).
- A corrupt or unreadable `shelf.json` loads as `items: Vec::new()` with `RecoveredFromCorrupt` (`shelf.rs:856-881`); `load_and_validate` on that empty list reports `dirty: false` (`886-993`), so nothing is rewritten and no backup is kept. `spawn_startup_shelf_loader` only dispatches non-empty items and never surfaces the status (`main.rs:1469-1486`).
- The first user mutation after such a load (drop, paste, delete) emits `SaveShelf` with the new list; the GC then deletes every retained pasted image/promise from the previous session, and `retain_exported_paths` deletes their export links. The shelf entries are already gone, so there is no reference left.
- A crash between the GC and the save does not orphan a *live* item's file (the keep list is the new snapshot); it can lose the new snapshot while leaving its payload in the cache, and the orphan is adopted as `Retained` on the next launch. The destructive case is the recovery path above, where the kept list is empty for reasons unrelated to the user's intent.

**Bug class:** destructive GC against a state that is not the source of truth, ordered before the write that would justify it. History: REG-046 (Quick Look temp cleanup), REG-044 (repeat paste), the #58 cache promotion test — all cleanup/lifetime bugs in this area.

**Root cause:** there is no owner of payload lifetime. The cache, the JSON file and the in-memory list are three independent stores, and the only link is a string path plus a save command. The store also has no backup/generation/quarantine, so "which items are live" cannot be recovered from disk.

**Blast radius:** every pasted screenshot/image and every promised file (the user may have no other copy); all text snippets in the same `shelf.json`; the export links for those images.

**Target design:** `ShelfStorage` owns `shelf.json`, the cache and exports. `apply(ShelfCommand)` produces a new `ShelfState`; a single writer thread persists it (generation + `shelf.json.bak` + directory fsync), *then* releases payloads that are no longer referenced, through a `Trash`/quarantine directory with a grace period (e.g., 7 days) rather than `unlink`. On load failure keep the corrupt file as `shelf.json.corrupt-<ts>` and start in a read-only/recovery state that never GCs. Retention is a lease on the payload, not a bool on a cache entry.

**Estimate / migration risk:** adds ~250 lines (storage module, backup, quarantine) and deletes the 7 scattered lifecycle calls; low behavioural risk if the quarantine is used first. The risky part is changing delete semantics; the user must approve (see §9).

**Verify:** a headless test that writes a corrupt `shelf.json` plus two cache files, runs load + one drop, and asserts both cache files still exist; a fault-injection test that fails the save and asserts no file was unlinked; an invariant test that every retained cache file is referenced by a persisted or quarantined item.

---

### 05-F2 — Offline, unreadable and TCC-denied files are pruned as if deleted — **P1 (data loss of staged references)**

**Evidence**

- `validate_shelf_item` (`glance-macos/src/shelf.rs:188-236`): if bookmark resolution succeeds but `fs::metadata(&resolved.path)` fails, it returns `BookmarkValidation::Invalid`; with no bookmark it does the same for `item.path`.
- `BookmarkValidation` has only `Valid | Refreshed | Invalid` (`shelf.rs:716-735`). There is no "unavailable/offline" state.
- `load_and_validate` prunes every `Invalid`, marks dirty, and `load_and_validate_shelf_store` rewrites `shelf.json` (`glance-core/src/shelf.rs:918-976`, `glance-macos/src/shelf.rs:240-248`).
- The live test only proves the *deleted* case (`shelf_live.rs:100-126`); there is no test for an unmounted volume, an unavailable network share, an unreadable file, or a TCC denial.
- The app is ad-hoc signed with no entitlements (`scripts/bundle-macos.sh:172-174`) and no file-access usage strings; bookmarks act as move trackers, not permission grants (INFERRED). Where TCC blocks only content reads rather than `stat`, the entry survives startup but its outbound actions fail silently (05-F4); where it blocks metadata (SPECULATIVE for TCC; measured for an unavailable network volume), the entry is pruned by this finding.

**Bug class:** conflating "cannot read now" with "does not exist", in a destructive startup pass. This is the same shape as the corrupt-load path (05-F1) and the `RecoveredFromCorrupt` status being discarded (05-F7).

**Root cause:** the validator returns a three-state enum that cannot express "unknown"; the store's only recovery action is prune; and the startup pass is the sole authority over the persisted list.

**Blast radius:** every staged file on an external disk ejected at login, a network home/SMB volume, a file the user has not granted Glance access to, or a file temporarily locked. One launch without the volume permanently deletes the entry (the file survives, the reference does not).

**Target design:** `PayloadState = Live { path, size } | Moved { path } | Offline { reason } | Missing`. `Offline` keeps the entry, shows a muted badge, and retries on volume-mount/TCC-change notifications; only `Missing` prunes, and only after a grace period or explicit user action. Startup must never rewrite `shelf.json` for `Offline`; it may rewrite for `Missing` with a backup.

**Estimate / migration risk:** +80–120 lines (state, mount/TCC retry, badge); low risk; existing tests keep passing. The main risk is that "offline" entries now count against the 16-item cap and need a visible affordance.

**Verify:** a headless test with a temp dir that disappears between save and load must keep the entry and not rewrite the file; a live test that unmounts a DMG (or uses a path on an ejected volume) and asserts the entry survives one launch; a TCC-denied path left as `Offline`.

---

### 05-F3 — Two threads write `shelf.json` with no serialization, backup or generation — **P1 (lost update)**

**Evidence**

- `ShelfStore` is just a path (`shelf.rs:826-829`); `save` is a read-modify-nothing full overwrite via temp+rename (`1012-1064`). There is no lock, generation or compare-and-swap.
- `Arc<ShelfStore>` is cloned into the startup loader thread (`main.rs:1469-1486`, `with_lazy_shelf` at `2089-2110`) and into the `ShelfAdapter` worker (`glance-macos/src/shelf.rs:508-513`, `596-602`).
- `load_and_validate_shelf_store` calls `store.save(&validated.items)` on the startup thread **when validation is dirty** (a prune, a stale bookmark refresh or a size change) (`glance-macos/src/shelf.rs:240-248`) while the worker may be processing a `SaveShelf` queued by a drop that happened during startup.
- The merge test (`shelf_bridge.rs:341-396`) simulates the *event* order (drop then `ShelfItemsLoaded`) but not the two disk writers; the machine's in-memory merge repairs the list only if the startup save did not land after the worker's save and the merge save.
- `ShelfStore::save` fsyncs the temp file but not the parent directory (`1037-1061`), so the rename is not crash-durable on APFS.

**Bug class:** lost update between two writers to one file, with no version. It is the classic "each subsystem owns a save" problem; it also means the persisted list can be older than the in-memory list after any crash.

**Root cause:** the store is a passive path shared by `Arc`, not an owner of writes. The command sink also treats save as fire-and-forget, so no component knows which snapshot is durable.

**Blast radius:** a staged item or a pruned/refreshed bookmark set can be silently lost or resurrected; the corruption path then feeds 05-F1.

**Target design:** one writer. `ShelfStorage` owns the file and the in-memory `ShelfState`; the startup loader hands the *raw file* (or a validated snapshot) to the same writer through the command channel; saves carry a monotonic `generation`; `save` writes `shelf.json.tmp`, fsyncs, renames, fsyncs the directory, and keeps the previous generation as `.bak`. Reading is only for recovery.

**Estimate / migration risk:** −1 thread (the startup loader becomes a storage message), +30 lines for generation/backup, ~zero API change if `ShelfCommand` absorbs it. Migration risk: startup no longer rewrites eagerly, so the first launch after a change may keep a stale doc until the first mutation; acceptable.

**Verify:** a stress test with two threads calling save with different snapshots and a generation check (the stale one must fail/retry); a test that kills after `save` returns and asserts either the old or the new doc, never a truncated one; a startup-drop race test that asserts the dropped item survives.

---

### 05-F4 — Five outbound actions, five resolution policies: moved-file drag-out is broken, AirDrop exposes cache names, and failures are silent — **P1 (functional + maintenance)**

**Evidence (MEASURED: five call sites)**

| Action | Code | Path used | Bookmark resolved? | Failure reported? |
|---|---|---|---|---|
| Drag out | `glance-ui/src/shelf.rs:151`, `184` → `ShelfFile::outgoing_path` (`shelf.rs:219-224`) | export link if it exists, else `path` | **No** | No (Rune writes a URL to nowhere) |
| Cmd+C | `machine.rs:1491` → `pasteboard.rs:482-514`/`524-574` → `resolve_copy_path` (`585-592`) | `outgoing_path` | **Yes** | No (`write_general_selection` bool ignored at `main.rs:1799-1801`) |
| AirDrop/Share | `machine.rs:1628-1631` (single) and `1646-1655` (all) → `airdrop.rs:387-412` | `file.path` (not `outgoing_path`) | Yes | Only if *all* items fail (`ShareFailed`) |
| Reveal | `shelf.rs:2052-2059` → `reveal_in_finder` (`glance-macos/src/shelf.rs:251-270`) | `path` | Yes | No (returns bool, ignored at `main.rs:1872-1878`) |
| Quick Look | `quicklook.rs:105-143` | bookmark URL, else `path` | Yes | No (returns false, ignored at `main.rs:1805-1824`) |

- The move story is real and tested for bookmarks: `shelf_live.rs:100-118` renames a file and the bookmark resolves to the new path. Drag-out is the only action that never resolves it; after a move it writes the stale path.
- AirDrop of a pasted image sends `…/Drop Cache/0012-Pasted Image 9f3a….png` because it uses `path`, while drag/copy use the friendly `export_path`. No test pins the AirDrop path for an image (`airdrop_ui.rs` and `share_bridge.rs` use plain `.pdf`/`.txt` paths).
- A deleted original: drag writes a dead URL, copy silently does nothing (`write_general_selection` returns false at `562-565`, main ignores it), reveal activates a dead URL, Quick Look shows an empty panel; only share reports.
- A moved original copied/quick-looked is fine; a moved original dragged is broken. This is the most user-visible asymmetry in the area.

**Bug class:** per-action reimplementation of "where is this payload now". History: #50 (file clipboard), #58 (friendly names), REG-044 (repeat paste), REG-114 (AirDrop host) — every new action chooses its own path rules.

**Root cause:** `ShelfFile` exposes three names and two paths (`display_name`, `display_name_override`, `visible_name`; `path`, `export_path`, `outgoing_path`) but no single resolution step that needs I/O. Each caller composes them differently; the bookmark resolver lives in the macOS layer, so the core cannot enforce one policy.

**Blast radius:** the primary gesture (drag a file out to another app) after any move; share naming for every pasted image; silent no-ops for copy/reveal/preview; four copies of error handling to maintain.

**Target design:** one `PayloadRef { stored_path, export_path, bookmark }` and one resolver in the macOS transfer adapter:

```rust
enum Outbound { Drag, Copy, Share, Reveal, Preview }
fn resolve_outbound(payload: &PayloadRef, how: Outbound) -> Result<ResolvedUrl, TransferError>;
// policy: export link for user-facing names (Drag/Copy/Share), bookmark-resolved URL if the
// stored path is absent; the caller never chooses fields.
```
The core passes the whole payload; the adapter returns `Resolved { url, display_name }` or a typed error that the core turns into a badge/log. Drag-out must resolve before the drag starts (the adapter can pre-resolve on prepare and persist the current path, or Rune must accept a resolved URL).

**Estimate / migration risk:** −80 lines of duplicated selection logic, +60 for the resolver; behaviour changes for moved-file drag (fix) and AirDrop names (fix). Migration risk: drag-out needs a synchronous bookmark resolve at press time (a few ms) or a pre-resolved path cached at prepare; if the user moves the file after staging, the cached path is stale, so resolve at press (fast for a local bookmark) or refresh on volume/TCC change.

**Verify:** a test that stages a bookmark, renames the file, and asserts drag/copy/share/reveal/preview all use the renamed path; an image test that asserts every outbound action uses `Screenshot.png`; a deleted-file test that asserts a typed error reaches the UI (badge/log) for each action.

---

### 05-F5 — Unguarded Objective-C promise callback (panic across FFI) and leaked pending batches — **P1 (safety)**

**Evidence**

- `start_promise_receive` builds an `RcBlock` whose body calls `promise_file_ready` directly (`glance-macos/src/drop.rs:618-624`). There is no `catch_unwind`; every other AppKit callback in the area that touches Rust state is guarded (`objc_guard::guarded`) or wraps manually (e.g., `generate_thumbnail_async` at `glance-macos/src/shelf.rs:363-386`, Quick Look blocks at `quicklook.rs:486-489`).
- `promise_file_ready` (`641-727`) takes a `Mutex`, calls `fs::metadata`, `DropCache::materialize_file`, and `sink(event)` (which locks the overlay update queue and wakes Rune). Any panic in those paths unwinds through the objc2 block trampoline into AppKit. REG-143's whole premise is that this must never happen (`docs/regressions.md:138`; `tests/regression_guards.rs:825-890`).
- `PromiseBatch` (`566-575`) has no `Drop`. If the source never calls the reader for every promised file (cancelled drag, source crash), `remaining` never reaches 0; the `.pending-` directory and any received files stay for the process lifetime. The only cleanup is `DropCache::prepare` on the *next process's first materialization* (`drop_payload.rs:683-706`), which is lazy and optional.
- The block captures `batch` and `sink`. AppKit retains the block for the receiver's lifetime (normal), so an abandoned receiver also keeps the `PromiseBatch` and its pending directory alive for the process lifetime; there is no registry or cancellation path.

**Bug class:** panic across an FFI boundary (undefined behaviour/abort) and resource lifetime tied to a callback that may never fire. History: REG-046 (partial-failure cleanup), REG-143/144 (panic containment in AppKit callbacks).

**Root cause:** one callback path was added without the area's own guard convention, and the batch has no owner/drop/timeout.

**Blast radius:** a panic in the drop/paste path crashes or corrupts the app while the user is dragging; abandoned promise drops grow the cache directory with partial files and can block later capacity.

**Target design:** wrap the block body in `objc_guard::guarded_void("drop.promise_reader", …)` (and make the sink panic-free by construction); give `PromiseBatch` a `Drop` that removes the pending dir; add a deadline timer (e.g., 30 s) after which the batch fails with `DropPayloadRejected`; register the batch in a small registry so it can be cancelled on app teardown/window loss.

**Estimate / migration risk:** +60 lines, no API change; risk is only the deadline (a very slow iCloud promise may need >30 s; make it generous and user-visible).

**Verify:** a test that panics inside a fake sink and asserts the process survives; a test that drops a batch without completing it and asserts the pending dir is gone and the cache count is unchanged after a simulated next launch; a live Finder drag of a large promise with a cancel.

---

### 05-F6 — Two drag destinations are registered on the overlay; the shipping view is untested and the tested handlers are not wired — **P1 (testability / silently swallowed drops)**

**Evidence**

- The native view (`glance-macos/src/drop.rs:294-444`) implements `draggingEntered/Updated/Exited`, `prepareForDragOperation`, `performDragOperation`, `draggingEnded`, `hitTest`, and a promise reader. None of these is constructed in any test: `drop_geometry.rs` tests only `canvas_point`/`target_at_view_point`/`expanded_layout`/`accepts_drop_payload`; `drop_payload.rs` tests only the classifier and a private-pasteboard round-trip; `pasteboard_live.rs` starts at the paste reader. `grep -rn "GlanceOverlayDropView\|install_overlay_drop_view" crates/*/tests` → no hits.
- The headless Shelf tests drive `Runtime::drag_files` (`crates/glance-ui/tests/shelf_ui.rs:120`, `191`; `crates/glance-ui/tests/airdrop_ui.rs:105`), which dispatches Rune's element handlers. Those handlers (`.on_drop_hover`, `.on_drop_files` at `glance-ui/src/shelf.rs:500-517`, `625-642`) would be fed by Rune's file-drop host path, which lives in `crates/rune/src/window/host/events.rs:363-365` (normal `Window`) and is absent from the overlay host (`crates/rune/src/overlay/any_host.rs:230` handles window events but has no `HoveredFile`/`DroppedFile` arm). Rune's own macOS drag destination (`crates/rune/src/platform/macos/drop.rs`) is installed only by `crates/rune/src/window/host/create.rs:172`, not by `crates/rune/src/overlay/lifetime.rs:501`. So on the overlay the `on_drop_*` handlers do not run, and the headless tests exercise a path that is not wired.
- There is also a **second registered destination**: every winit window, including the overlay, is created with a `WindowDelegate` (`vendor/winit/src/platform_impl/macos/window.rs:26-38`) that conforms to `NSDraggingDestination` (`vendor/winit/src/platform_impl/macos/window_delegate.rs:367-430`) and registers `NSFilenamesPboardType` (`window_delegate.rs:665-670`). It returns `true` from `draggingEntered`/`performDragOperation`, but the overlay host ignores its `HoveredFile`/`DroppedFile` events. If AppKit chooses the window delegate over Glance's subview — the choice is AppKit-internal and depends on hit-testing and registration order (SPECULATIVE: not verified on a live window here) — the drop is **silently swallowed**: neither path receives it. This is a plausible root cause of the original #14 symptom ("Finder file drops never reached the Shelf") and remains a live risk on every macOS/Rune/winit update.
- The module comment at `glance-macos/src/drop.rs:3-5` only says Rune installs no overlay destination; it does not account for winit's delegate, so the "one destination" premise is false even at pin `81a4765`.
- The Rune handlers are a *second* zone mapping (per-element hover) rather than the shared `DropLayout`, so if they ever become wired they would disagree at the gap/neutral shell.

**Bug class:** multiple drag destinations for one window with no ownership; tests that exercise a seam that is not the production seam. History: REG-130 ("the AirDrop live test used a synthetic host instead of the real overlay path") is the same failure mode; REG-027/REG-156 show Rune/winit-version-coupled input surprises.

**Root cause:** the app built its own drop view because Rune lacked overlay support, then left both winit's delegate and Rune's handlers in place; the test harness cannot instantiate the AppKit view without a GUI, so it tests the unused handler path.

**Blast radius:** a Finder/browser drag can be silently dropped depending on AppKit's destination choice; zone routing, copy-vs-move mask, promise/image materialization and hit-testing can regress without a red test; a Rune/winit update can activate a third path with Rune's temp files and no 16/64/128 MiB bounds.

**Target design:** make the overlay a single-destination window: at install, call `unregisterDraggedTypes()` on the window (or replace/suppress the winit delegate's drag methods) and register only the Glance view; assert at runtime that exactly one view in the hierarchy is registered for the accepted types. Delete the `on_drop_*` handlers from `glance-ui/src/shelf.rs` (the UI renders `machine.drop()` only). Add a headless `DropPlan` decision function (`types + point + bounds → Option<DropPlan>`) and a live test that installs the view on a test window, drives a real drag through the virtual session, and asserts exactly one `DropFilesDropped` (and zero swallowed drops). Add a guard on the Rune/winit pin that fails if the overlay gains a second destination.

**Estimate / migration risk:** −30 UI lines, +150 test lines, +1 live harness stage. Migration risk: unregistering the window's types must not break other Rune windows in the same process (Settings is native; there are none in production today).

**Verify:** the new live test must fail if `performDragOperation` is bypassed or if the winit delegate swallows the drop; a runtime/debug assertion reports the number of registered destinations; a test asserts text/URL drags are rejected and file/promise/PNG/TIFF accepted at the exact `DropLayout` rectangles.

---

### 05-F7 — The area is invisible to diagnostics — **P1 (observability)**

**Evidence (MEASURED)**

- `grep -rn "diag::log"` in the ten scope files → **0**. `grep -rn "eprintln"` → 2 (`glance-macos/src/shelf.rs:245`, `600`), both for save failures, both to stderr, which for a Finder-launched `.app` goes nowhere.
- `ShelfLoadStatus` (Loaded/Missing/RecoveredFromCorrupt) is returned by `load_or_empty` (`shelf.rs:700-714`, `856-881`) and never read outside tests; `load_and_validate_shelf_store` discards it (`glance-macos/src/shelf.rs:240-248`). `pruned_count`/`refreshed_count` are likewise discarded.
- `Ok(None)` from the paste reader is a silent no-op (`main.rs:1782`); `write_general_selection` and `preview_shelf_entries` return bools that are assigned to `_` (`1799-1801`, `1814`); `reveal_in_finder` likewise (`1876`).
- `ShelfItemInvalidated` (a staged file disappeared between drop and prepare) removes the item without a line (`shelf.rs:2026-2028`).
- `DropPayloadRejected` is shown in the notch but not logged; `ShareFailed` likewise (`machine.rs:784-804`).
- `glance_core::diag::log` exists and is used heavily for calendar/media/hover (`glance-core/src/diag.rs:52-70`; init at `main.rs:7231`); the Shelf simply never calls it.

**Bug class:** a user bug report ("my screenshots vanished", "AirDrop did nothing", "the notch won't close") cannot be diagnosed from `Logs/Glance.log` because the area produces no line. This is exactly the problem the brief calls out for Settings (`Glance.log` records nothing), now repeated in the Shelf.

**Root cause:** no owner emits lifecycle events; each adapter returns a bool or an event with no log site. The store has no status consumer.

**Blast radius:** support and the audit itself; regressions in this area are only findable by manual reproduction. It also hides the data-loss paths (05-F1/F2) from the developer.

**Target design:** a small, bounded `shelf` scope log: one line per stage (source: drop/paste/share; item count; accepted/rejected reason), one per prune/refresh (path hash, reason: missing/offline/corrupt), one per save (generation, bytes, item count, ok/err), one per outbound action failure, one per share session start/terminal, one per Quick Look open/close/failure. Never per frame, never file contents. ~15 call sites, ~40 lines. Leave `ShelfLoadStatus` in the store and log it at startup with the corrupt file's backup path.

**Estimate / migration risk:** +40 lines; no behaviour risk.

**Verify:** a headless test asserts a corrupt load + prune + save produces 3 log lines with stable tokens; a live test asserts a rejected oversize image logs the reason.

---

### 05-F8 — Batch mutations are O(n) full-document saves plus O(n) main-thread cache scans; the dormant path joins a worker draining that queue — **P1 performance (unmeasured)**

**Evidence**

- One 16-file drop: `on_files_dropped` emits 1 `SaveShelf` (`shelf.rs:1688`); then the worker emits 16 `ShelfItemPrepared` (`glance-macos/src/shelf.rs:558-565`), and `on_item_prepared` emits 1 `SaveShelf` **each** (`shelf.rs:2023`). Total 17 full-document clones/serializations/fsyncs, each cloning the whole item vector (`shelf.rs:1013-1017` clones again inside the worker).
- Each `SaveShelf` is handled on the main thread and calls both `retain_cached_paths` and `retain_exported_paths` (`main.rs:1837-1838`). `retain_only` canonicalizes every cache entry and every keep path (`drop_payload.rs:563-570`, `804-806`); `retain_exported_paths` does a `read_dir` plus canonicalize per directory (`glance-macos/src/drop.rs:209-230`). For a 16-item shelf and ~16 cache entries that is roughly 48 + 32 `canonicalize`/`stat` per save → **≈1,300 file syscalls on the main thread** for one drop (estimate; formula O(items × (cache_entries + exports)) × saves).
- The first save also triggers the lazy `DropCache::prepare` scan (readdir + stat + sort + possible unlinks) on the main thread (`drop_payload.rs:683-745`), because `cache()` is initialized inside `retain_only`.
- `TrimEphemeralCaches` on deep dormant calls `adapter.shutdown()` (`main.rs:1617-1621`), which sends `Shutdown` and joins (`glance-macos/src/shelf.rs:482-493`). The worker processes its mpsc FIFO first (`528-606`), so the join waits for every queued `PrepareItem` (including `fs::metadata` + `canonicalize` + bookmark creation on possibly-slow volumes) and every queued save.
- `SaveShelf` also sends the full vector through the mpsc (one clone per mutation) and the worker pretty-prints it; a text-heavy shelf at 256 KiB × 17 ≈ 4.3 MiB written plus 17 fsyncs for one file drop.

**Bug class:** per-item effects instead of one batch effect, and cache maintenance coupled to persistence rather than to a coalesced background sweep. The user-visible symptom is dropped frames/latency exactly when dropping a batch, and a slow dormant/quit. No gate measures Shelf drop latency, so this is invisible in the certified numbers.

**Root cause:** `SaveShelf(Vec<ShelfEntry>)` is both "persist" and "run GC"; the reducer has no transaction/coalescing concept; the worker has no prioritization or cancellation.

**Blast radius:** main-thread jank during drops/pastes/deletes on network homes or large caches; slow deep dormant; SSD write amplification; a stalled volume blocks persistence and quit.

**Target design:** `ShelfStore::apply` returns `StorageIntent { dirty, released: Vec<PayloadId> }`; a coalescing writer (dirty flag + one write per run-loop turn / 100 ms) persists once per batch; GC is a separate `Sweep` job on the storage thread with a debounce and no main-thread syscalls. `PrepareItem` should not save at all if the resolved metadata is unchanged. The worker should have two priorities (save/teardown > prepare/thumbnail) and `shutdown` should cancel pending prepares rather than drain them.

**Estimate / migration risk:** 17 saves → 1, ~1,300 main-thread syscalls → 0; +150 lines for coalescing/sweep. Migration risk: a crash before the coalesced write loses at most one batch (bounded), which the generation/backup design in 05-F3 covers.

**Verify:** headless test counts `SaveShelf` emissions for a 16-file batch (expect 1 staging save + 0 per prepared item, or 1 coalesced save); a timing trace on the Mac for drop→settled; a gate assertion that the main thread makes no `canonicalize` calls during a drop (instrument the cache with a counter).

---

### 05-F9 — 17 mutation methods, 8 save sites and 3 near-duplicate staging routines; invariants are maintained by convention — **P1 (maintainability / bug class)**

**Evidence (MEASURED)**

- `ShelfState` has 17 `pub(crate) fn on_*` methods (`shelf.rs:1605-2130`) reached from 28 Shelf/drop event arms in `dispatch` (`machine.rs:721-804`, plus drag wake at 648-649). Each must remember: validate id, mutate, clean thumbnails, clean `requested_thumbnails`, clamp page, reconcile selection/anchor/lead, clear highlights (sometimes), bump revision, emit save (sometimes). The expected cleanup differs per method and is not encoded in a type.
- `SaveShelf` appears at 8 sites (`shelf.rs:1637, 1688, 1741, 1857, 2013, 2023, 2076, 2111`), with different conditions; `on_files_dropped` always saves, `on_items_loaded` only if `(had_existing && appended) || sanitized`, `on_item_prepared` always saves even when metadata is identical.
- Three staging routines are near-copies: `on_files_dropped` (1643-1690), `on_texts_pasted` (1696-1742), `stage_pasted_files` (1791-1859). The first does **not** select or highlight the new items; the latter two do. `on_image_pasted` routes through `stage_pasted_files` and needs `machine.rs:1571-1597` to special-case the duplicate (present existing) — a workaround for staging not returning what happened.
- Selection invariants are spread over `replace`/`toggle`/`retain_live`/`reconcile_selection_after_removal`/`sort_selection_by_item_order` (`shelf.rs:1373-1443`, `2193-2227`) and 8 tests. `retain_live` has two different `live` closures and is called from 9 places.
- The recent history is exactly this class: #4 (partial cleanup), #8 (hit-test drift), #9 (selection order/allocations), #12 (repeat paste), #59 (plain-click collapse), #58 (title override + export path). None is a logic error in one reducer; each is a missed cleanup/sync point.

**Bug class:** hand-maintained state invariants across many entry points. The brief's canonical example is the Settings focus chain; here it is the selection/thumbnail/cache trio.

**Root cause:** the model is a struct with public fields and a bag of event-specific methods, not a reducer over an explicit command set with validated invariants. "Stage" is copy-pasted rather than one function parameterized by source.

**Blast radius:** every new Shelf feature (reorder, rename, pin, tabs, multi-page drag) must touch 2-5 of these methods and their cleanup; one miss is a stale selection, a stuck highlight, a leaked thumbnail or a missing save.

**Target design:**

```rust
pub enum ShelfCommand {
    Load(Vec<ShelfEntry>),
    Stage { sources: Vec<StageSource>, select: SelectionPolicy, origin: StageOrigin },
    Select { id: String, click: ClickKind },
    Remove { ids: Vec<String> },
    Page { delta: i32 },
    Prepared { id: String, meta: ResolvedMeta },
    Invalidated { id: String, reason: MissingReason },
    Thumbnail { id: String, epoch: Epoch, image: Arc<[u8]> },
    ShareFinished { session: SessionId, outcome: ShareOutcome },
}
pub fn apply(&mut self, cmd: ShelfCommand) -> Effects; // one place per invariant
```
with `Selection::retain(&items)`, `Page::clamp(&items)`, `Thumbnails::sync(&items)` called once at the end of `apply`, and a `StageOutcome { added: Vec<Id>, presented: Option<Id> }` returned so duplicates are a normal result, not a machine special case.

**Estimate / migration risk:** −250 to −350 lines (three stagers → one, per-event cleanup → one path), 17 methods → 9 commands; behaviour becomes uniform (drops select/highlight like pastes — a product decision). Migration risk: the machine and all tests call the old methods; mechanical but broad. Do it after the storage split to avoid a big-bang.

**Verify:** property tests over random command sequences asserting the invariants (ids ⊆ items, lead ∈ ids, anchor live, page in range, thumbnails ⊆ items, text budget ≤ 256 KiB, ≤16 items); one test per command for effects.

---

### 05-F10 — Multiple producers of drop-hover truth with producer-side dedupe; the highlight can stick — **P2**

**Evidence**

- Native view keeps `drag_active`, `last_active`, `last_zone` and suppresses duplicate `DropSessionChanged` (`glance-macos/src/drop.rs:287-292`, `499-511`). `hitTest` uses `drag_active` (`432-442`).
- Core keeps the authoritative `DropState.active/zone` (`glance-core/src/drop.rs:170-272`).
- Rune handlers would be a third producer (`glance-ui/src/shelf.rs:500-517`, `625-642`); they are not wired on the overlay today (05-F6).
- The passive edge monitor also emits `DragEnteredNotch`/`DragLeftNotch` (`glance-macos/src/hover.rs:30-31`). `on_drag_wake` guards against downgrading a zone (`machine.rs:1234-1240`) but `DragLeftNotch` is handled as an unconditional `on_drop_session_changed(false, None)` (`machine.rs:649`).
- Reset paths (`enter_suspended`, `on_escape`, `on_toggle`, `on_drop_files_dropped`, `on_force_deep_dormant`) clear the core state; the view's `last_active/last_zone` are not reset and will suppress the next identical update. Sequence: drag over Shelf → core receives `DragLeftNotch` (queued before the passive monitor was disabled on expand, or from a leave rect mismatch) → highlight off → the view still believes active/Shelf → subsequent `draggingUpdated` publishes nothing → the shelf stays unhighlighted while the drag remains over it. The drop still works (`perform` reads the pointer), but the affordance is wrong. Conversely, a core reset while the view stays active leaves the view's `hitTest` self and the next zone change may republish incorrectly.
- There is no epoch/version the view must echo, so it cannot know the core reset.

**Bug class:** cached view state without an invalidation story; multiple writers to one truth. History: #8 (hit-test drift) and REG-027 (Rune input state) are adjacent.

**Root cause:** the event stream has no sequence number; the view dedupes for performance; the passive monitor and the drag destination have different rectangles and lifecycles.

**Blast radius:** highlight flicker/stuck-off, occasional "Release to stage" stuck-on after a cancelled drag, and a `hitTest` that intercepts clicks until the next drag.

**Target design:** one `DropHover` store (core) with a monotonic `epoch`; every producer sends the full target *without* dedupe (cheap: one small struct per drag update) and the core dedupes by value + epoch; on any core reset the epoch advances and the view resends on the next update. Delete `last_active/last_zone` from the view (keep `drag_active` only for `hitTest`), and make `DragLeftNotch` a no-op while `DropState` was set by a native drag (`if self.drop.native { return none }`) or simply remove the passive monitor's drag events once the native view exists (it is only needed to wake the notch before the panel appears).

**Estimate / migration risk:** −30 lines, +1 field; low risk. The passive monitor's drag wake is still needed from DeepDormant before the panel exists; keep `DragEntered` only.

**Verify:** a test that applies `DropSessionChanged(Shelf)`, then `DragLeftNotch`, then `DropSessionChanged(Shelf)` and asserts the revision/hilight; a headless test that mimics the view's dedupe and shows the epoch forces a resend; a live drag across the gap/columns.

---

### 05-F11 — `close_fenced` is one boolean with two independent owners and almost no reset path — **P2**

**Evidence**

- `close_fenced: bool` (`machine.rs:153`); `is_close_fenced = close_fenced || share.is_active()` (`371-373`); `on_close_fence` (`1835-1848`).
- Writers: the Shelf context menu sets true on right-click and false in the popup callback (`glance-ui/src/shelf.rs:1032`, `1081`); drag start/end sets true/false (`1019-1024`); tests set it directly.
- `close_fenced = false` has only four reset sites: scene reset (`machine.rs:563`), display suspend (`1003`), `on_force_deep_dormant` (`1857`), and Settings open (`1906`); `on_close_fence` (`1839`) is the writer that sets it either way. Neither `enter_warm_dormant` (`2297-2327`), `enter_compact_pill`, `collapse_from_expanded`, `on_escape`, `on_toggle`, nor the **deep-dormant timer** path (`enter_deep_dormant`, `2329-2350`) resets it. If a popup is destroyed by a collapse without running its callback, the fence stays true across every later expand/collapse cycle: the notch will not auto-collapse again until the user opens Settings, the display sleeps, or a force-deep-dormant occurs.
- Overlap: a right-click menu open (fence true) plus a drag end (fence false) releases the fence while the menu is still open; a nested fence needs an owner/count.

**Bug class:** ownerless boolean latch used by two features; no reset on state transition. History: REG-045/REG-047 are the same shape (selection/hotkey latches).

**Root cause:** the fence models "something is open" as a bool, not as a set of owners or a session token.

**Blast radius:** a stuck expanded notch that ignores hover leave indefinitely (until Settings/display sleep); a menu dismissed by collapse mid-interaction; tests only cover one owner at a time (`shelf_bridge.rs:307-338`, `share_bridge.rs:299-400`).

**Target design:** `Fence { owners: SmallSet<FenceOwner>, generation: u64 }` with `FenceOwner::ContextMenu(u64)`, `Drag(u64)`, `Share(SessionId)`; the core derives `is_close_fenced` as `!owners.is_empty() || share.is_active()`. Reset all non-share owners on any collapse and bump the generation. The UI sends an owner token, not a bool.

**Estimate / migration risk:** +40 lines; low risk; the share fence can stay as-is.

**Verify:** a test with menu+drag overlapping in both orders; a test that collapses with a fence held and asserts the next expansion is unfenced; a UI test that a menu callback after collapse is a no-op.

---

### 05-F12 — `DropCache::prepare` adopts crash leftovers as Shelf-owned and can refuse new pastes — **P2**

**Evidence**

- `prepare` scans the cache root once per process and registers every existing file as `retention: Retained` (`drop_payload.rs:729-743`), regardless of whether it was transient (share-only) or orphaned.
- `ensure_capacity` only evicts `Transient` entries (`604-626`); with a cache full of adopted files it returns `CacheFull`. The test explicitly pins "a full retained cache refuses a new payload instead of evicting Shelf files" (`crates/glance-core/tests/drop_payload.rs:474-510`).
- Cleanup only happens on `retain_only` from `SaveShelf` (`563-570`), i.e. after a successful shelf mutation. A first action that is an image paste/drop fails with "Drop cache full (max 32 files / 256 MB)" (`drop_payload.rs:183-189`) and there is no UI path to clear it.
- Scenario: a crash/kill during AirDrop of many images (transient), or an earlier corrupt `shelf.json` (05-F1) leaves 32 files; the next launch's first paste is refused.

**Bug class:** a recovery scan that guesses ownership, plus a hard capacity refusal with no user affordance. History: #58 cache promotion; `drop_payload.rs` tests around adoption.

**Root cause:** retention is not persisted; on restart the cache cannot know which files the Shelf owns. Marking everything retained is the safe choice for data, but it turns orphans into a wedge.

**Blast radius:** blocked paste/drop until a shelf mutation; wasted disk; confusing badge.

**Target design:** persist a `cache-index.json` (id → {path, bytes, retention, shelf_id}) atomically with `shelf.json` (same generation), or derive ownership by scanning the persisted shelf paths *before* marking; anything not referenced is `Orphaned` (evictable, quarantined for a grace period). On `CacheFull`, evict orphans/LRU *retained* entries to quarantine rather than refusing (or surface a "Manage Drop Cache" action).

**Estimate / migration risk:** +100 lines (index) or +40 (scan persisted refs first); migration must handle an existing cache without an index by treating unreferenced files as orphans (safe only with quarantine).

**Verify:** a test that pre-populates a cache root with 32 files, loads an empty shelf, and asserts a new paste succeeds and the old files are quarantined; a test that a referenced file is never evicted.

---

### 05-F13 — ~340 lines of test-only public API ship in the app — **P2**

**Evidence (MEASURED, approximate)**

- `verify_airdrop_delegate_and_raii_cleanup` 157 lines (`airdrop.rs:680-836`), invoked only by `airdrop_live.rs`.
- `probe_airdrop_service_title` (`646-652`), `source_window_for_probe` (`343-345`), `has_active_session`/`active_scoped_guard_count` (`449-458`).
- `drop_cache_root` (`135-138`), `pending_payload_dir_count` (`140-150`), `export_shelf_file_in` (`179-198`), `retain_exported_paths_in` (`209-230`) — used by `drop_exports.rs`/`shelf_live.rs`.
- `read_private_pasteboard_text`/`files` (`pasteboard.rs:313-365`) — used by `live_e2e.rs`.
- `PreviewState`/`preview_state` (`quicklook.rs:20-42`, `584-619`) — used by `quicklook_live.rs`.
- `ShelfAdapter::is_worker_started` (`438-440`), `ShelfState::set_for_scene` (`shelf.rs:1585-1603`), `ShareState::set_for_scene` (`share.rs:104-112`), `DropState::set_for_scene` via machine.
- These are not env-var branches (the brief's usual test-mode smell), but they are public surface compiled and linked into the shipped binary, and they keep test logic in product modules. The AirDrop verification helper in particular duplicates the real controller's setup and teardown, so it can drift from the shipped path (REG-130 is precedent).

**Bug class:** the tested path is a parallel implementation of the production path; public API grows for tests; a refactor must update test-only helpers that look like product API.

**Root cause:** no test-feature gating; no "seam" object that both production and tests construct.

**Blast radius:** maintenance and binary size (small); the risk is a test proving the helper, not the app.

**Target design:** put live-harness helpers behind `#[cfg(feature = "live-tests")]` (the workspace already has a separate live harness concept) or move them into a `glance-macos/src/testing.rs` module gated by `cfg(any(test, feature = "qa"))`; keep only `pub` what the app uses. Replace `verify_airdrop...` with a test that drives `LazyShareController::share_items` and captures the events (the controller already supports a test sink).

**Estimate / migration risk:** −250 to −300 lines from the shipped binary; low risk (feature plumbing in `Cargo.toml` + CI).

**Verify:** `cargo build -p glance-macos` without the feature must not export the helpers; a grep guard that `verify_airdrop_delegate_and_raii_cleanup` is not in the default build.

---

### 05-F14 — Clipboard text and screenshots are persisted in plaintext with default permissions and no backup exclusion — **P2 (privacy)**

**Evidence**

- `shelf.json` stores full text snippets verbatim (`shelf.rs:286-301`, serde text field) in the DataRoot (`~/Library/Application Support/Glance` or a dev root), with default `create_dir_all`/`File` permissions (`ShelfStore::save` uses `OpenOptions` with no mode; `shelf.rs:1037-1045`).
- Pasted images/promises are stored in `Drop Cache` with the same default permissions; there is no `NSURLIsExcludedFromBackupKey` equivalent, no `0o700`, and no encryption.
- Quick Look writes full text snippets to `$TMPDIR/glance-shelf-preview-*.txt` with `mode(0o600)` (`quicklook.rs:196-220`) and removes them on close; a crash leaves them.
- The app is ad-hoc signed and not sandboxed (`scripts/bundle-macos.sh:172-174`), so every local process running as the user can read these files; Time Machine/backup tools copy them.
- A password copied with Cmd+C and pasted into the Shelf (a natural use of a scratch shelf) stays readable until evicted (up to 16 items / 256 KiB).

**Bug class:** a clipboard utility becoming a plaintext secret store without disclosure or retention policy. This is a product/data-safety decision, not a code bug, but the current design makes it the default.

**Root cause:** the Shelf treats text as just another persisted tile; no `Secret`/ephemeral classification; DataRoot isolation (ADR 0004) covers dev/prod separation, not privacy.

**Blast radius:** user secrets in backups, other local accounts, forensic images; screenshots of sensitive content in the cache.

**Target design (needs a user decision):** mark text snippets `Ephemeral` by default (memory only, cleared on quit) with an opt-in "keep"; store the drop cache under `~/Library/Caches/Glance` (excluded from backup by convention) or set the backup-exclusion xattr; `0o700` dirs and `0o600` files; document in Settings. At minimum, exclude the cache and shelf from backup and disclose persistence.

**Estimate / migration risk:** +60 lines; product decision required; migrating existing `shelf.json` text to ephemeral would lose user data, so keep it until the user clears.

**Verify:** a test asserting new files are `0600` and dirs `0700`; a test that the cache path is marked excluded (xattr) or lives under Caches; a Settings copy review.

---

### 05-F15 — Silent truncation/rejection asymmetries — **P3**

**Evidence**

- A drop of >16 files stages 16 and silently ignores the rest (`shelf.rs:1646-1660`).
- A paste of >16 file URLs is truncated in the reader (`pasteboard.rs:425`, `454`) and staged silently.
- Text >64 KiB or invalid UTF-8 is a silent no-op: `read_text_from` returns `None` (`pasteboard.rs:301-311`), `read_clipboard_from` returns `Ok(None)` (`59-83`), and main ignores `Ok(None)` (`main.rs:1782`). An oversized *image*, by contrast, shows a badge (`read_image_from` returns `Err`).
- A 17th item evicts the oldest item and (for images/promises) deletes its cache copy with no notice; a 5th max-size text evicts the oldest text (`shelf.rs:806-817`).
- A promise batch with one bad file rejects the whole batch (`drop.rs:716-726`), while a file-URL drop accepts the good ones.
- Share silently drops unresolvable items and still reports success with the original `item_count` (`share.rs:124-153`; `airdrop.rs:387-412`).

**Bug class:** inconsistent acceptance/rejection reporting across sources; the user cannot tell "nothing happened" from "rejected" or "partially accepted".

**Root cause:** each reader returns a different error shape (`Option`, `Result`, bool) and the core has only one rejection channel (`DropRejection`) used by some paths.

**Blast radius:** user confusion and support load; silent data loss on the 17th item (for images).

**Target design:** one `TransferOutcome { accepted: usize, rejected: Vec<Reject> }` for every source and every outbound action; show a single bounded summary badge ("16 of 20 staged", "Text too large (max 64 KB)"); never evict silently at the cap (refuse the new item or show "Shelf full — remove an item").

**Estimate / migration risk:** +80 lines; changes UX at the cap (product decision).

**Verify:** tests for 17 files, 65 KiB text, invalid UTF-8, 17th image eviction, and a partial promise batch, each asserting a visible outcome.

---

### 05-F16 — Schema version and load status are dead; identity is a 64-bit FNV hash and a lossy string — **P3**

**Evidence**

- `SHELF_SCHEMA_VERSION = 1` is written (`shelf.rs:1012-1016`) and never read; `ShelfDocument.version` is deserialized and ignored (`748-758`). A future v2 document opened by this build would be accepted (unknown fields ignored by serde) and re-saved in v1 shape, losing data.
- `ShelfLoadStatus`/`pruned_count`/`refreshed_count` are discarded (05-F7).
- `stable_path_id` is a 64-bit FNV-1a of the path (`588-612`); `identity_key`/`on_item_prepared` compare **lossy** `to_string_lossy()` strings (`shelf.rs:227-229`, `1978-1994`; `share.rs:249-256`; `drop_payload.rs:804-806`). Two distinct non-UTF-8 paths can map to the same identity, causing a false duplicate merge and deletion of an entry; a 64-bit collision would merge two different files under one UI key/export dir (negligible probability, but the id is also the export directory name, so a collision is destructive).
- `normalize_path` can produce a relative path for inputs that climb above the root (`shelf.rs:568-586`).

**Bug class:** persistence with no migration contract; identity derived from lossy/truncated data.

**Root cause:** version/status were added for observability but never consumed; ids were chosen for cheapness (no dependency) and reused as storage keys.

**Blast radius:** future schema changes; rare non-UTF-8 path corruption; no way to diagnose a corrupted doc.

**Target design:** read `version`; refuse/backup a newer version; bump on the storage rewrite; ids become UUIDv5 from the canonical path bytes (or a SHA-256 prefix) and are never reused as directory names without a check; identity comparisons use `OsStr`/canonical bytes, not lossy strings.

**Estimate / migration risk:** +30 lines; id changes require a one-time migration of `export_path` dirs and `shelf.json` ids (keep the old id as `legacy_id` for export dirs). Low risk if migrated.

**Verify:** a v2 doc test; a non-UTF-8 path duplicate test (Unix bytes); a migration test.

---

### 05-F17 — Dead/duplicated pasteboard code, duplicated teardown, mislabeled panic guards — **P3**

**Evidence**

- `write_general_files` (`pasteboard.rs:482-514`) is used only by `pasteboard_live.rs`; production uses `write_general_selection` (`524-574`), which duplicates its file-item construction. `read_general_text`/`read_general_file_paths` (`295-311`, `399-456`) are test-only wrappers.
- `ActiveNativeSession::teardown` and `Drop` duplicate the same detach/close logic (`airdrop.rs:175-202`).
- `dragging_updated` is wrapped with the label `drop.draggingEntered` and `dragging_ended` with `drop.draggingExited` (`glance-macos/src/drop.rs:319`, `416`), so panic logs name the wrong method; `wantsPeriodicDraggingUpdates` is unguarded but pure (allowed).
- `verify_airdrop...` (05-F13) duplicates controller setup/teardown.
- `read_private_pasteboard_files` writes items but never `releaseGlobally` (unique boards are reclaimed with the object; fine).

**Bug class:** copy-paste drift; misleading diagnostics.

**Root cause:** incremental additions without deletion; no lint/guard for duplicate pasteboard item construction.

**Blast radius:** ~150 lines maintained twice; a future fix to one write path misses the other; panic labels mislead.

**Target design:** one `write_items(&[ClipboardItem])` used by both public writers; delete the test-only wrappers (move to the test); one `teardown(&mut self)` called from `Drop`; correct labels; a regression guard that each selector's guard label matches the selector.

**Estimate / migration risk:** −120 lines; no behaviour change.

**Verify:** the live pasteboard tests still pass using the selection writer; the guard test maps selector→label.

---

### 05-F18 — Thumbnail bookkeeping hides failures, generates off-page thumbnails, and over-requests resolution — **P3**

**Evidence**

- `requested_thumbnails` is removed only on a successful `on_thumbnail_ready` (`shelf.rs:2030-2050`) or removal; a Quick Look failure sends no event (`glance-macos/src/shelf.rs:568-576`, `586-594`), so the item is never retried in that session (`request_visible_thumbnails` skips it at `2144-2146`). Only a deep-dormant epoch bump clears the set (`2160-2169`).
- `PrepareItem` starts a Quick Look thumbnail for **every** dropped file, even the 12 off-page (`glance-macos/src/shelf.rs:567-576`), so a 16-file drop launches 16 XPC requests while only 4 are visible.
- The request is 48 pt @2x = 96 px (`shelf.rs:340-357`) but the tile draws at 38 pt (`glance-ui/src/shelf.rs:112`), i.e. 76 px @2x; the cache and the QL work are ~26% larger per axis than needed (576 KiB vs ~361 KiB max). Minor.
- A stale-epoch completion is correctly dropped, but the id stays in the new `requested` set if the new request never completes (same failure mode).

**Bug class:** async request bookkeeping without a failure path; eager work for invisible items.

**Root cause:** `generate_thumbnail_async` has no error callback; `PrepareItem` conflates metadata prep and thumbnail; the tile size and request size are separate constants.

**Blast radius:** missing thumbnails until restart; CPU/IO spikes on batch drops; ~200 KiB of avoidable cache/GPU memory.

**Target design:** one `ThumbnailRequest { id, epoch }` table with `Pending | Ready | Failed(at)` and a retry budget/timeout; request only visible (or next-page) items; derive the request size from `TILE_PREVIEW * scale` (or keep 96 for Retina sharpness but document it); one `Thumbnails` trait seam so failure/retry is testable without QuickLook.

**Estimate / migration risk:** −40/+80 lines; low risk.

**Verify:** a fake-thumbnail test with a failure then a retry; a test counting requests for a 16-file drop (expect ≤4 + page changes); a byte-budget assertion.

---

## 3. Hand-maintained invariants inventory

| Invariant | Places that must agree | What breaks when they don't | Make it structural |
|---|---|---|---|
| A payload's user-facing name | `ShelfFile.display_name` (`shelf.rs:128`), `display_name_override` (`152`), `visible_name` (`211-215`), export filename (`glance-macos/src/drop.rs:174-198`), UI tile (`glance-ui/src/shelf.rs:1086`) | Hash names in tiles/drags/shares; two names for one item | One `Payload { stored, display, export }` with one resolver |
| Where the payload is now | `path` (`shelf.rs:130`), `export_path` (`160`), `outgoing_path` (`219-224`), `bookmark_b64` (`133`), `resolve_copy_path` (`pasteboard.rs:585-592`), `resolve_share_urls` (`airdrop.rs:387-412`), `PreviewItem::from_entry` (`quicklook.rs:105-143`), `reveal_in_finder` (`glance-macos/src/shelf.rs:251-270`) | Moved-file drag broken; stale refs; silent failures | One `resolve_outbound(payload, how)` |
| Selection consistency | `ShelfSelection.replace/toggle/retain_live` (`shelf.rs:1373-1443`), `reconcile_selection_after_removal` (`2193-2222`), `on_remove_selection` (`2082-2112`), `present_existing_item` (`1779-1789`), tab activation (`1948-1960`) | Stale selection/anchor/lead; keyboard target lost | `Selection::retain(&items)` called once per apply; property tests |
| Thumbnail bookkeeping | `thumbnails` cache (`shelf.rs:1213-1330`), `requested_thumbnails` (`1456`), `clear_thumbnails` (`2160-2169`), `on_thumbnail_ready` (`2030-2050`), `request_visible_thumbnails` (`2134-2156`), GPU `shelf_pixels` (`notch_shell.rs:662-684`) | Missing/leaked thumbnails; GPU/CPU divergence | One `ThumbnailTable` keyed by id with a state enum; UI derives its GPU map |
| Page bounds | `page` (`shelf.rs:1460`), `page_count` (`1503-1505`), `clamp_page` (`2229-2234`), `visible_items` (`1490-1497`), `on_set_page` (`2114-2130`) | Empty page / wrong items | `Page::clamp` in one post-apply step |
| Item/text caps | `SHELF_MAX_ITEMS` (`shelf.rs:26`), per-text 64 KiB (`31`), total 256 KiB (`37`), `sanitize_entries` (`764-820`), paste readers (`pasteboard.rs:425,454`), UI labels (`glance-ui/src/shelf.rs:663-670`) | Silent truncation, eviction, deleted cache copies | One `Limits` + one `Stage` admission function returning an outcome |
| Cache retention vs Shelf references | `DropCache.retention` (`drop_payload.rs:338-368`), `retain_only` (`563-570`), `mark_share_pending` (`536-548`), `release_share_pending` (`551-553`), `shutdown_drop_cache` (`glance-macos/src/drop.rs:281-285`), `SaveShelf` in main (`1837-1838`), `ShareItems`/`CancelShare` (`1891`, `1915`) | Deleted-only copy; leaked files; blocked paste | `PayloadLease` owned by the store; one writer |
| Export directory identity | `ShelfFile.id` (`shelf.rs:126`), `export_shelf_file` dir (`glance-macos/src/drop.rs:190`), `retain_exported_paths` (`204-230`), `export_path` persisted (`shelf.rs:160`) | Orphan links; stale bytes; wrong name | Export link derived from the payload id at prepare; sweep by id |
| Drop geometry | `DropLayout` (`drop.rs:36-134`), Rune `DropLayout::AIRDROP_WIDTH/SHELF_WIDTH` (`glance-ui/src/shelf.rs:490,588`), native hit test (`glance-macos/src/drop.rs:477-489`), UI drop handlers (`500-517`, `625-642`) | Zones drift; dead/live mismatch | One geometry (already good); delete the second hit-test path |
| Tile metrics | `ShelfTrayMetrics` (`glance-ui/src/shelf.rs:47-109`), render (`979-1106`), press hit test (`250-259`) | Clicks select the wrong tile (REG-040/#8) | Already single-sourced; keep the test |
| Drop-hover truth | `DropState` (`drop.rs:170-272`), view `drag_active/last_*` (`glance-macos/src/drop.rs:287-292`, `499-511`), Rune handlers (`500-517`), passive monitor (`hover.rs:30-31`), `on_drag_wake` (`machine.rs:1234-1240`) | Stuck highlight; stale hitTest | One store + epoch; delete duplicate producers |
| Close fence | `close_fenced` (`machine.rs:153`), `is_close_fenced` (`371-373`), menu (`glance-ui/src/shelf.rs:1032,1081`), drag (`1019-1024`), share (`share.rs:81-99`) | Notch won't close; menu dismissed | Fence owner set |
| Text display contract | `SHELF_TEXT_MAX_BYTES` (`shelf.rs:31`), `text_display_name` (`615-631`), Quick Look temp write (`quicklook.rs:196-220`), tile (`glance-ui/src/shelf.rs:959-971`) | Full text in a tile; over-cap temp file | One `TextPayload` type |
| Data root path rules | `DataRoot::shelf_path/drop_cache_dir` (`data_root.rs:231-238`), `shelf_path_for_home` (`shelf.rs:681-686`), `drop_cache_path_for_home` (`drop_payload.rs:750-755`) | Dev/prod collision or wrong path | Delete the `*_for_home` duplicates; tests use DataRoot |
| Share session fence | `ShareState.next_session_id` (`share.rs:136-144`), `ActiveNativeSession.session_id` (`airdrop.rs:163-173`), `DropCache.share_pending` (`drop_payload.rs:367`), `on_share_event` (`glance-macos/src/drop.rs:269-278`) | Stale completions; deleted mid-share file | One session id passed to the cache lease |

---

## 4. State inventory

| State | Owner | Duplicated / derived | Invalidation story | Risk |
|---|---|---|---|---|
| `items: Vec<ShelfEntry>` | `ShelfState` (`shelf.rs:1454`) | `shelf.json`; `SaveShelf` clones | Save on mutation (async, no ack) | Stale disk vs memory (05-F3) |
| `selection {ids,anchor,lead}` | `ShelfState` (`1339-1344`) | none (good) | Pruned on removal/tab; never persisted | Invariant drift (05-F9) |
| `highlighted_ids` | `ShelfState` (`1459`) | none | Cleared on select/toggle, not on drop; replaced on paste | Stale highlight across a drop |
| `page` | `ShelfState` (`1460`) | UI reads | Clamped on structural change | — |
| `thumbnails` (CPU) | `ShelfState` (`1455`) | GPU `shelf_pixels` in UI | Epoch fence; deep dormant clear | 3 copies (CPU, GPU, pool) |
| `requested_thumbnails` | `ShelfState` (`1456`) | none | Success/removal/epoch | Stuck on QL failure (05-F18) |
| `thumbnail_epoch` | `ShelfState` (`1457`) | carried in commands/events | Incremented on clear | — |
| `revision` | `ShelfState` (`1461`) | memo keys | Bumped per visible change | Missed bump → stale UI |
| `ShelfStore.path` | `main`/worker (`Arc`) | two threads | none | 05-F3 |
| `shelf.json` content | disk | in-memory items | atomic rename, no backup/dir fsync | 05-F1/F3 |
| `DropCache.entries` | global `OnceLock<Mutex>` (`glance-macos/src/drop.rs:114-126`) | disk files | `prepare` latch; GC by `retain_only` | 05-F12 |
| `DropCache.prepared` | cache | none | never reset | Missed files added while running |
| `export_path` | `ShelfFile` | `Exports/<id>/` dir | `retain_exported_paths` on save | Orphan dirs/links |
| `bookmark_b64` | `ShelfFile` | original path | refresh on stale only | Stale/offline (05-F2) |
| `DropState` | machine (`drop.rs:170-176`) | view `last_active/last_zone`, Rune handlers | value dedupe; reset on escape/toggle/drop/suspend, not on collapse | 05-F10 |
| `drag_active` (view) | `GlanceOverlayDropView` | core drop state | set/cleared by AppKit callbacks | Stuck hitTest |
| `close_fenced` | machine (`153`) | share active OR | Settings/suspend/force/scene only; not on collapse | 05-F11 |
| `ShareState.active/next_id/outcome` | machine (`share.rs:68-73`) | native session id | session id fence | — |
| `share_pending` | `DropCache` | share session | terminal event releases all | Unfenced but safe by controller |
| `shelf_pixels` + pool | `NotchShellState` (`86-88`) | core thumbnails | `sync_shelf_pixels` on revision | Pool retains 16 textures |
| `ShelfAdapter.worker` | main slot (`main.rs:136`) | none | lazy spawn; shutdown on dormant/quit | Join stalls (05-F8) |
| App-config→shelf (none) | — | — | — | — |

---

## 5. Performance & memory notes for this area

**CPU / allocations**

- `ShelfEntry` is cloned into every `SaveShelf` (`shelf.rs:1637` etc.); `ShelfStore::save` clones again (`1013`). With 256 KiB of text and 17 saves, ~4.3 MiB of copying per 16-file drop (estimate; text + item structs).
- `ShelfFile::identity_key` allocates a `String` for every comparison; dedupe is O(n²) at n≤16 (fine), but `on_item_prepared` and `load_and_validate` scan with it.
- `ShelfFile::outgoing_path` calls `Path::exists` (a `stat`) per drag/copy payload build on the main thread (`shelf.rs:219-224`); `write_general_selection` then stats again (`pasteboard.rs:586`).
- `retain_only`/`retain_exported_paths` canonicalize every path on the main thread (`drop_payload.rs:804-806`, `glance-macos/src/drop.rs:214-225`): ~1,300 syscalls for a 16-file drop (05-F8 estimate).
- `pasteboard_types` allocates a `Vec<String>` on every `draggingUpdated` (`glance-macos/src/drop.rs:519-524`, called at `461`), i.e. per mouse move during a drag (~60–120 Hz, ~8–12 Strings each).
- `ShelfState::on_files_dropped` → `PrepareItem` for all 16 → 16 QL XPC requests (`glance-macos/src/shelf.rs:567-576`), only 4 visible.
- `read_general_clipboard` copies up to 64 MiB of image bytes on the **main thread** (`pasteboard.rs:117-127`, `main.rs:1740-1770`); the worker then probes, hashes (FNV over the whole image), writes and converts (`drop_payload.rs:460-499`, `pasteboard.rs:200-285`). A 64 MiB clipboard paste can stall the UI for a frame or more before the worker starts.
- `materialize_pasted_image`/`start_image_materialization` spawn one thread per paste/drop (`glance-macos/src/drop.rs:242-266`, `729-750`); no pool, no join, no limit beyond user actions.
- `shelf_item_tile` builds ~10 `String` keys per tile per rebuild (`glance-ui/src/shelf.rs:119-137`, `914-1106`); 4 tiles × revision changes. Small.
- `ShelfTrayMetrics`/`DropLayout` are cheap constants; `expanded_layout()` recomputes `NotchDimensions::expanded()` per drag update (fine).
- `ShelfAdapter` worker serializes saves behind bookmark creation and thumbnails (`glance-macos/src/shelf.rs:528-606`), so a slow volume delays persistence; `shutdown` drains the queue before joining (`482-493`).

**Memory**

- Thumbnails: CPU ≤576 KiB (`THUMBNAIL_MAX_TOTAL_BYTES`), GPU up to 16 `Pixels` at ≤96×96 plus a 16-entry `shelf_pixel_pool` of 1×1 textures (`notch_shell.rs:608-624`); `upload_shelf_pixel` clones `thumb.rgba` (`977-982`) for a third transient copy during upload.
- Text: ≤256 KiB in memory + on disk + in the save clone.
- `DropCache`: ≤256 MiB disk, no in-memory bytes (paths only), 32 entries.
- Quick Look: one panel + up to 16 item URLs + 16 security-scoped guards + temp files; all released on close (`quicklook.rs:173-193`, `549-582`), except on crash (temp files).
- AirDrop: zero idle objects; a 1×1 transparent host window for direct AirDrop (`airdrop.rs:102-161`), released with the session.
- Pasteboard: up to 64 MiB `NSData` + `Vec` for an image paste; up to 16 file URLs; no pasteboard cache.

**ObjC/FFI lifetimes (what is sound, what is not)**

- `NSPasteboard`: all reads/writes are main-thread, use process-wide AppKit type constants, and retain only for the call (`pasteboard.rs:59-151`, `482-574`). Sound. The reader copies image bytes before returning, which is the main-thread cost above.
- Drag destination: `GlanceOverlayDropView` is a `MainThreadOnly` `define_class!` view with `guarded` callbacks; the one unguarded block is the promise reader (05-F5). `hitTest:` returning nil unless `drag_active` (`drop.rs:432-442`) is the fragile part: it makes destination selection depend on a flag set by the same AppKit callbacks it gates (05-F6).
- Drag source (Rune): the source is kept in a thread-local until the next drag, `Drop` reports `Cancelled` if AppKit never ends the session, and the app's windows are muted/unmuted around the drag (`crates/rune/src/drag_out/macos.rs:39-45`, `101-130`). Sound, but external; the source does not know about Glance's drop view, so a drag released over the notch is accepted by Glance rather than cancelled (the item dedupes, so it is a no-op).
- `NSSharingService`/`NSSharingServicePicker`: the delegate is retained in `ActiveNativeSession` because AppKit holds it weakly; `teardown` detaches both delegates, closes the picker, drops the host window and the security-scoped guards on every path (`airdrop.rs:163-202`, `347-385`). Sound and well tested live. The 157-line verification helper duplicates this setup (05-F13).
- `QLPreviewPanel`: dataSource/delegate are `assign`, so the controller is kept in a thread-local and the panel owner is cleared before the controller drops (`quicklook.rs:438-445`, `549-582`); temp files and scopes are released on close, and `handle_event` retains itself across `orderOut` (`279-291`). Sound. Edge: a close that is not a key-window resign (`windowWillClose` without resign-key) relies on `orderOut` triggering the observer; a crash leaves temp `.txt` files (05-F14).

**Timers / wakes**: none in this area. Quick Look loads `QuickLookUI.framework` on first use (`quicklook.rs:347-361`); AirDrop creates `NSSharingService` only on explicit invocation. The worker thread exists only after the first shelf command (`ShelfAdapter::new` is dormant; `ensure_worker_started` at `503-519`) and is shut down on `TrimEphemeralCaches`/quit. This is a genuine strength.

---

## 6. Testability & observability

**What is testable without the real OS (and is tested well)**

- The whole core model: `ShelfEntry`/ids/text/caps (`shelf_metadata.rs`, `shelf_text.rs`), selection (`shelf_selection.rs`), staging/paste/save effects (`shelf_files.rs`, `shelf_text.rs`, `shelf_image_paste.rs`), startup merge (`shelf_bridge.rs`), thumbnail cache bounds (`shelf.rs`, `shelf_metadata.rs`), drop geometry/hit test both sides (`drop.rs`, `drop_geometry.rs`), share FSM (`share_bridge.rs`), UI rendering/press/paging/drag payload (`shelf_ui.rs`, `airdrop_ui.rs`). This is ~9,700 test lines for ~8,400 source lines — a high ratio, and the tests are behavioural rather than mock-heavy.
- The `FakePlatform` seam captures commands and timers (`platform.rs:627-732`), so every command/effect sequence is assertable.

**What can only be tested live (and how it is covered today)**

- Bookmarks/rename/delete: `shelf_live.rs` (real `NSURL` bookmark).
- Quick Look thumbnail: `shelf_live.rs`; full panel: `quicklook_live.rs` (opt-in, real key events).
- Pasteboard read/write/priority/TIFF conversion: `pasteboard_live.rs` (private boards + restore guard).
- AirDrop service/delegate/RAII: `airdrop_live.rs` (no UI sheet).
- Export hard links: `drop_exports.rs`.
- **Not covered at all**: the native drop view (05-F6), promise receiving, image drag-in, the `DragLeftNotch` interaction, offline/TCC validation, corrupt-cache GC, the two-writer race, save/quit ordering.

**Missing seams**

1. `FileOps`/`Storage` trait for the store and cache (read/write/rename/unlink/fsync/stat) — would make GC, corrupt recovery and save ordering testable, including fault injection.
2. A `Pasteboard` trait/value (`Vec<Item { types, data }>`) so `read_clipboard_from` priority/error logic runs headlessly against fixtures (today only the AppKit path is tested; the pure part is just `classify_payload_types`).
3. A `Thumbnails` trait returning `Pending/Ready/Failed` so retry, epoch and memory are testable without QuickLook.
4. A `DragDestination` decision function (`types + point + bounds → DropPlan`) separated from the `NSView`, plus a live harness that installs the real view.
5. A `Clock`/`Deadline` for promise batches (timeout) and startup grace.
6. An `OutboundResolver` seam (05-F4) that the live tests can point at a renamed/deleted file.

**What a user bug report can be diagnosed from today**

Almost nothing. `Logs/Glance.log` has calendar/media/hover lines but **no** Shelf lines. A report like "my screenshot disappeared" or "AirDrop didn't work" gives:
- no record of the load status, pruned items or corrupt recovery;
- no record of saves (generation, count, failure);
- no record of the drop source, rejection reason or share failure;
- only `eprintln!` on save failure to a stream a Finder-launched app does not keep;
- no cache inventory/count in telemetry (the gate measures thumbnail bytes, not cache bytes/entries).

This is the same observability failure the lead found in Settings, repeated in a more destructive area. The minimum viable fix is ~15 log sites and a `Drop Cache` count in the gate report.

---

## 7. Target architecture for this area

### 7.1 The shape

```
                    one declarative description per source
   ┌───────────────────────────────┐        ┌────────────────────────────────────┐
   │ ShelfCommand (pure)           │        │ TransferRequest (pure)             │
   │ Load/Stage/Select/Remove/Page │        │ Incoming { files|promise|image|text }│
   │ Prepared/Invalidated/Thumb/   │        │ Outgoing { drag|copy|share|reveal|  │
   │ ShareFinished                 │        │            preview }               │
   └───────────────┬───────────────┘        └────────────────┬───────────────────┘
                   ▼                                         ▼
        ┌──────────────────────┐                  ┌────────────────────────────┐
        │ ShelfStore (reducer) │                  │ TransferService (deep)     │
        │ items, selection,    │                  │ one resolve_outbound,      │
        │ page, thumbnails,    │                  │ bounded payloads, typed    │
        │ revision, invariants │                  │ outcomes, one error path   │
        └──────────┬───────────┘                  └──────────────┬─────────────┘
                   │ Effects                                     │ OS adapters (narrow traits)
                   ▼                                             ▼
        ┌──────────────────────┐                  ┌────────────────────────────┐
        │ ShelfStorage (owner) │                  │ Pasteboard / DragIn / DragOut│
        │ single writer thread │                  │ Share / Preview / Thumbs   │
        │ shelf.json + backup  │                  │ (value types only)         │
        │ cache + leases       │                  └────────────────────────────┘
        │ quarantine/Trash     │
        └──────────────────────┘
                   │ ShelfView snapshot (Arc)
                   ▼
        ┌──────────────────────┐
        │ Rune view (read-only)│  ← no drop handlers, no path policy, no cache
        └──────────────────────┘
```

### 7.2 Interfaces (sketch)

```rust
// glance-core/src/shelf/model.rs  (pure; no std::fs, no AppKit)
pub struct ShelfStore {
    items: Vec<Payload>,
    selection: Selection,
    page: Page,
    thumbnails: ThumbnailTable,
    revision: u64,
}
pub enum ShelfCommand {
    Load(LoadedShelf),
    Stage { sources: Vec<StageSource>, origin: StageOrigin },
    Select { id: PayloadId, click: ClickKind },
    Remove { ids: Vec<PayloadId> },
    Page { delta: i32 },
    Prepared { id: PayloadId, meta: ResolvedMeta },
    Invalidated { id: PayloadId, reason: UnavailableReason },
    Thumbnail { id: PayloadId, epoch: Epoch, image: Arc<[u8]> },
    ShareFinished { session: SessionId, outcome: ShareOutcome },
}
pub struct Effects { pub commands: Vec<StorageCommand>, pub ui: bool, pub log: Vec<ShelfEvent> }

// glance-core/src/shelf/payload.rs
pub enum Payload {
    File { id, stored: PathBuf, bookmark: Option<Bookmark>, display: String,
           export: Option<PathBuf>, state: PayloadState },
    Text { id, text: TextPayload }, // <=64 KiB, first-line display derived
}
pub enum PayloadState { Live, Moved(PathBuf), Offline { reason }, Missing }

// glance-core/src/transfer.rs
pub struct TransferService<S: Storage, P: Pasteboard, D: DragIn, O: DragOut, H: Share, Q: Preview> { … }
impl … {
    pub fn receive(&mut self, pasteboard: &P) -> TransferOutcome;
    pub fn send(&mut self, payloads: &[PayloadRef], how: Outbound) -> Result<Resolved, TransferError>;
}

// glance-core/src/storage.rs
pub trait Storage {
    fn write_atomic(&mut self, doc: &ShelfDoc, gen: Generation) -> Result<(), StorageError>;
    fn materialize(&mut self, source: Source, lease: Lease) -> Result<PayloadId, StorageError>;
    fn release(&mut self, id: PayloadId, how: Release) -> Result<(), StorageError>; // Quarantine | Trash
    fn sweep(&mut self, referenced: &[PayloadId]) -> SweepReport;
    fn recover(&mut self) -> RecoveryReport; // corrupt/partial/offline
}
```

Key properties this makes structural:
- one writer and one document generation → no lost updates, no GC-before-save;
- `PayloadState::Offline` exists → startup cannot mistake "not mounted" for "deleted";
- `resolve_outbound(how)` is the only place a path/name is chosen → moved-file drag and image naming fixed for all five actions;
- `Lease` ties a cache file to a shelf item → no adoption guessing and no corrupt-load wipe (recovery report + quarantine);
- `TransferOutcome` gives every source/action the same accepted/rejected reporting;
- the UI receives a `ShelfView { items: Arc<[TileView]>, page, selection bitset, thumbs }` and has no drop handlers or path logic.

### 7.3 What it replaces

| Today | Lines | After |
|---|---:|---|
| `ShelfState` 17 methods + `ShelfSelection` + staging ×3 | ~600 | one reducer + `Selection`/`Page`/`ThumbnailTable` ~350 |
| `ShelfStore` save/load + validation policy | ~240 | `ShelfStorage` ~200 + `Storage` trait ~60 |
| `DropCache` + scattered GC call sites (7) | ~350 | `Storage::materialize/release/sweep` + index ~250 |
| 5 outbound policies + bool returns | ~250 | `TransferService::send` + `resolve_outbound` ~140 |
| native drop view + promise reader + image worker | ~500 | same OS code behind `DragIn` ~450 (kept, tested) |
| pasteboard adapters (2 write paths) | ~600 | one write path ~450 |
| AirDrop/QuickLook test helpers | ~340 | behind `cfg(feature="qa")` (0 in ship) |
| UI drop handlers + tile/path logic | ~1,100 | `ShelfView` renderer ~900 |

**Estimate (INFERRED from line counts):** source 8,408 → **6,800–7,200** (−1,200 to −1,600, ~15–20%), with ~340 of that being test-only API moved out of the shipping binary. Public functions in core shelf.rs 120 → ~70. `SaveShelf` sites 8 → 1. Cache lifecycle call sites 7 → 1. Drop-hover producers 3 → 1. Outbound path policies 5 → 1. State copies (drop/hover) 3 → 1; (thumbnails) 2 → 1 CPU + 1 derived GPU.

### 7.4 Incremental migration (shippable at every step)

1. **Resolution first (low risk, high user value).** Add `PayloadRef`/`resolve_outbound` in `glance-macos`; route drag/copy/share/reveal/preview through it; fix drag-out for moved files and share names for images; return typed errors and log them. Tests: renamed/deleted file for all five actions. No model change.
2. **Storage ownership.** Introduce `ShelfStorage` with a single writer thread and a generation/backup; move `ShelfAdapter::save_items`, the startup validator and the `DropCache` GC behind it; persist a cache index or derive ownership before marking; add quarantine. Fix the save-before-GC order, add a corrupt-file backup, add `Offline`. Tests: corrupt recovery, fault injection, offline volume, two-writer race.
3. **Reducer.** Replace the 17 `on_*` methods with `ShelfCommand::apply` + post-apply invariant checks; delete the three staging copies; unify drop/paste selection policy (product decision); keep the event adapter thin. Property tests.
4. **Transfer seam + UI.** Delete the Rune `on_drop_*` handlers; add the `DragIn` decision seam and a live drop test; make the UI render `ShelfView`; move the test helpers behind `cfg(feature="qa")`.
5. **Cleanup + observability.** Delete `write_general_files`/test wrappers, fix guard labels, add the ~15 log sites, add the drop-cache gauge, add a drop-latency trace to the gate.

Migration risk: step 1 is safe; step 2 changes delete semantics (quarantine) and startup behaviour (offline), so it needs a user decision and a one-release shadow mode; step 3 is a broad mechanical change best done after tests; step 4 depends on the Rune overlay decision (v1.4 issue #74 may replace the whole view); step 5 is safe.

---

## 8. Cross-area observations

- `crates/glance-ui/src/notch_shell.rs:608-624` — `recycle_shelf_pixel` keeps up to 16 `Pixels` at 1×1 in a pool after `TrimEphemeralCaches`, so "0 graphics" on deep dormant is approximate for the UI owner (auditor 08).
- `crates/glance-macos/src/objc_guard.rs:34` — every contained AppKit panic, including Shelf drop-view panics, increments `settings_window::CONTAINED_PANICS` (`settings_window.rs:394-400`); the counter is owned by Settings but reports the whole app (auditor 02/03).
- `crates/glance-macos/src/hover.rs:30-31` — the passive edge monitor is a third producer of drag-session events for the machine (auditor owning hover/background).
- `crates/glance-core/src/platform.rs:381` — `SaveShelf(Vec<ShelfEntry>)` puts the whole persisted model through the command seam; the v1.4 native runtime (#68/#74) will need a different storage contract (auditor 13).
- `crates/glance-core/src/shelf.rs:681-686` and `drop_payload.rs:750-755` duplicate `DataRoot` path rules; ADR 0004 says new paths must derive from `DataRoot` (auditor for data root/ADR).
- `crates/glance-core/src/machine.rs:371-373` — the close fence is part of the machine's focus/auto-close policy; the fence owner fix must coordinate with the focus auditor.
- `crates/rune/vendor/winit/src/platform_impl/macos/{window,window_delegate}.rs` (Rune pin `81a4765`) — every winit window's delegate is an `NSDraggingDestination` registered for `NSFilenamesPboardType`; the Rune overlay host ignores its `HoveredFile`/`DroppedFile` events. The overlay therefore has two drag destinations and AppKit chooses; a winit/Rune update can change the outcome with no Glance code change (auditor for dependencies/v1.4).
- `crates/glance-app/src/main.rs:7231` — `diag::init` is wired; the Shelf simply does not use `diag::log` (auditor for diagnostics).
- `docs/regressions.md:51-58` — REG-040–047 are all in this area and all cleanup/boundary bugs; the ledger records the symptom tests, not the lifetime owner (auditor for process/regressions).
- `crates/glance-macos/src/quicklook.rs:205` — Quick Look temp text uses `std::env::temp_dir()`, not `DataRoot` (minor ADR 0004 deviation; ephemeral).

---

## 9. Open questions for the user / lead

1. **Delete semantics.** Removing a pasted image deletes Glance's only copy (issue #58 says this is intended). Should Remove send it to the macOS Trash (recoverable) or require confirmation? Should the 17th-item eviction refuse instead of silently deleting the oldest pasted image?
2. **Shelf size.** Is 16 items still the right cap now that images can be the only copy? A larger cap, or a "pinned/keep" concept, changes the cache math.
3. **Offline files.** Should an entry whose volume is not mounted stay visible (with an "offline" badge) and count against the cap, or be hidden but retained? The current behaviour (prune) is the one to change either way.
4. **Persistence of text.** Clipboard text often contains secrets. Should snippets be ephemeral (memory-only until an explicit "keep"), or is plaintext `shelf.json` acceptable? Should the drop cache be excluded from Time Machine/iCloud?
5. **Drop selects?** After a drop, should the new items be selected/highlighted and the Shelf take keyboard mode (like paste), or stay mouse-only? This determines the unified `Stage` policy.
6. **Text sharing.** AirDrop/System Share currently refuses text-only shelves. Is sharing text in scope, or is the file-only rule intentional?
7. **Drag-in of text/URLs.** A text drag is rejected while Cmd+V works. Is that deliberate?
8. **Security-scoped bookmarks.** The app is not sandboxed, so bookmarks are move trackers, not permissions. Keep them (and the TCC/offline complexity), or replace with volume/inode checks?
9. **v1.4 ordering.** The native Shelf tab (#74) reuses "existing glance-macos drop, pasteboard and Quick Look integrations". Should the storage/transfer refactor land before #74 (so the native view is built on the new seam), or after (so it does not block v1.4)?
10. **Drop latency budget.** Is there a user-approved ceiling for Shelf drop→settled (e.g., ≤50 ms for 16 files)? Without one, the save storm (05-F8) cannot be gated.

---

## 10. Coverage table

Every file in scope was read completely. Rune files were read selectively as context for the seam and are listed separately.

| File | Lines | Read fully? |
|---|---:|---|
| `crates/glance-core/src/shelf.rs` | 2,392 | yes |
| `crates/glance-core/src/drop.rs` | 277 | yes |
| `crates/glance-core/src/drop_payload.rs` | 845 | yes |
| `crates/glance-core/src/share.rs` | 259 | yes |
| `crates/glance-macos/src/shelf.rs` | 614 | yes |
| `crates/glance-macos/src/drop.rs` | 833 | yes |
| `crates/glance-macos/src/pasteboard.rs` | 598 | yes |
| `crates/glance-macos/src/airdrop.rs` | 843 | yes |
| `crates/glance-macos/src/quicklook.rs` | 641 | yes |
| `crates/glance-ui/src/shelf.rs` | 1,106 | yes |
| `crates/glance-core/tests/shelf.rs` | 233 | yes |
| `crates/glance-core/tests/shelf_bridge.rs` | 396 | yes |
| `crates/glance-core/tests/shelf_files.rs` | 362 | yes |
| `crates/glance-core/tests/shelf_image_paste.rs` | 372 | yes |
| `crates/glance-core/tests/shelf_metadata.rs` | 323 | yes |
| `crates/glance-core/tests/shelf_paste_hotkey.rs` | 347 | yes |
| `crates/glance-core/tests/shelf_quicklook.rs` | 231 | yes |
| `crates/glance-core/tests/shelf_selection.rs` | 507 | yes |
| `crates/glance-core/tests/shelf_text.rs` | 635 | yes |
| `crates/glance-core/tests/drop.rs` | 435 | yes |
| `crates/glance-core/tests/drop_payload.rs` | 711 | yes |
| `crates/glance-core/tests/drop_payload_limits.rs` | 339 | yes |
| `crates/glance-core/tests/share_bridge.rs` | 532 | yes |
| `crates/glance-macos/tests/shelf_live.rs` | 263 | yes |
| `crates/glance-macos/tests/pasteboard_live.rs` | 1,178 | yes |
| `crates/glance-macos/tests/quicklook_live.rs` | 560 | yes |
| `crates/glance-macos/tests/airdrop_live.rs` | 186 | yes |
| `crates/glance-macos/tests/drop_exports.rs` | 81 | yes |
| `crates/glance-macos/tests/drop_geometry.rs` | 118 | yes |
| `crates/glance-macos/tests/drop_payload.rs` | 91 | yes |
| `crates/glance-ui/tests/shelf_ui.rs` | 1,604 | yes |
| `crates/glance-ui/tests/airdrop_ui.rs` | 503 | yes |
| `crates/glance-app/src/main.rs` (shelf/drop/share/paste/quit regions) | ~680 of 7,279 | partial: 1458-1915, 2089-2180, 2235-2370; other regions read only by grep |
| `crates/glance-core/src/machine.rs` (Shelf/drop/share regions) | ~750 of 2,609 | partial: 700-805, 985-1020, 1190-1360, 1440-1665, 1830-1850, 2170-2330; rest by grep |
| `crates/glance-core/src/platform.rs` | 733 | yes (full file) |
| `crates/glance-core/src/data_root.rs` | 350 | yes |
| `docs/adr/0004-data-root-isolation.md` | 41 | yes |
| `docs/regressions.md` (Shelf rows) | 210 (157 entries) | partial: rows REG-040–047, REG-107, REG-114, REG-130, REG-143, REG-153, REG-173, REG-179 |
| Rune `crates/rune/src/platform/macos/drop.rs` | ~470 | selective: header, `install`, `perform`, `receive`, pasteboard item builder |
| Rune `crates/rune/src/drag_out/macos.rs` | ~460 | selective: source, mask, pasteboard items, mute/within-app |
| Rune `crates/rune/src/overlay/lifetime.rs` | ~600 | selective: window creation (around 483-530) and absence of drop install |
| Rune `crates/rune/src/window/host/create.rs` | — | grep only (`drop::install` at 172) |
| Rune `crates/rune/src/el/drop.rs` | — | selective: `on_drop_files`/`on_drop_hover` docs |

**Tests read but not in scope** (cross-check only): `crates/glance-core/tests/regression_guards.rs` (REG-107/143), `crates/glance-macos/tests/settings_interaction_live.rs` (`qa_contained_panic_count` usage).
