# glance-e2e — seam-3 notch parity suite

Renderer-independent end-to-end tests for the Glance notch. The suite talks only to
[`NotchDriver`](src/lib.rs): platform events in, virtual time forward, content/actions/timers out.
No Rune type appears in the interface, so the v1.4.0 native notch implements the same trait and
the scenarios run unchanged.

- `tests/notch_e2e.rs` — the parity suite (36 scenarios: lifecycle/pointer, media/battery,
  scoped `Cmd+V`/keys, Shelf/drag/drop, Calendar, displays/fullscreen, teardown).
- `tests/notch_stress.rs` — seam-5 randomised stress, `#[ignore]` by default:

  ```bash
  GLANCE_STRESS_SECS=600 cargo test -p glance-e2e --test notch_stress -- --ignored --nocapture
  ```

The reference adapter (`CoreNotchDriver`) runs the production `NotchMachine` over
`FakePlatform`. See `docs/agents` notes in the ticket workspace for the v1.4.0 hand-off
(`notes/notch-e2e-parity.md`) and coverage (`notes/notch-coverage.md`).
