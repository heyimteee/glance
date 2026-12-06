# Grand audit — December 2026

Read-only audit of Glance v1.3.3 at commit `02629e6`, plus the synthesis the renewal plan (#88)
is based on. The audit changed no code. These files are the historical evidence, kept verbatim;
the glossary and the ADRs are the current, maintained summary of the vocabulary and decisions.

- **Scope:** 13 area reports (13,911 lines) and all 157 regression-ledger rows classified.
- **Labels inside the reports:** MEASURED / READ, plus INFERRED / SPECULATIVE. The synthesis adds
  LEAD-VERIFIED / REPORTED for claims the lead re-checked.
- **Contract:** `00-SYNTHESIS.md` §8 lists the decisions the user made on 2026-12-06; they are
  recorded in spec #88, not restated here.
- **Ledger classification:** `09-appendix/ledger-classification.tsv` (machine-readable) and
  `09-appendix/ledger-table.md` (human-readable).
- **Not committed:** the `publish/` working folder from the audit; issue bodies are the
  published form.
- Some reports contain the audit machine's local paths and commands. They are historical
  evidence, not current instructions. A future `check-docs.sh` must exempt this folder from
  current-document rules (placeholders, local paths, stale numbers).

## Index

| File | Focus |
|---|---|
| [`00-SYNTHESIS.md`](00-SYNTHESIS.md) | Verdict, scoreboard, eight root causes, the decisions only the user could make, report index |
| [`00-BRIEF.md`](00-BRIEF.md) | The auditor brief: method, labels, rules |
| [`01-settings-window.md`](01-settings-window.md) | Settings: three layout systems, hand-wired rows, the clipped page |
| [`02-app-composition.md`](02-app-composition.md) | Composition root, harness in the product, silent subsystem failures, no sleep/wake |
| [`03-core-state-machine.md`](03-core-state-machine.md) | The coordinator, `hovered`/`dismissed`, config in six forms, timers |
| [`04-media-pipeline.md`](04-media-pipeline.md) | Media clock, session, artwork ownership, fabricated snapshots |
| [`05-shelf-transfer.md`](05-shelf-transfer.md) | Shelf stores, payload lifetime, the pasted-image data-loss chain |
| [`06-system-integrations.md`](06-system-integrations.md) | Calendar, battery, Memory page, logs |
| [`07-macos-windowing-input.md`](07-macos-windowing-input.md) | Five hover detectors, display/full-screen copies, focus by convention |
| [`08-notch-ui-rune.md`](08-notch-ui-rune.md) | Rune, Metal memory, theme drift, accessibility |
| [`09-test-architecture.md`](09-test-architecture.md) | Ledger evidence, source-grep guards, the untestable Settings module |
| [`09-appendix/`](09-appendix/) | Ledger classification, ledger table, coverage table |
| [`10-harness-gate.md`](10-harness-gate.md) | The gate that does not gate, the `qa_*`/`GLANCE_*` surface, the typed seam |
| [`11-performance-efficiency.md`](11-performance-efficiency.md) | Launch Metal, counting allocator, thread-per-step, memory floors |
| [`12-reliability-safety.md`](12-reliability-safety.md) | Panic containment, worker lifecycles, persistence, logging, signing |
| [`13-project-process.md`](13-project-process.md) | Layering, public surface, vocabulary, ADRs, versioning, process |

## Current documents derived from this audit

- [`GLOSSARY.md`](../../../GLOSSARY.md) — one meaning per domain term, with the avoided synonyms.
- [`docs/adr/`](../../adr/) — ADRs 0006–0011 record the ceilings, signing, versioning, test-hook,
  harness and diagnostic-log decisions.
- [`docs/regressions.md`](../../regressions.md) — the live ledger; the audit's classification is a
  snapshot, not a replacement.
