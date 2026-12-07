# glance-gate

Dev-only Gate runner. It does not ship in the product and has no product-crate dependency.

- `plan(table, request, host) -> Result<Plan, PlanError>` is pure. It selects the requested
  Test Tier, refuses a visible or real-cursor stage without a typed away approval, and orders
  stages by phase and by likelihood divided by cost.
- `run(plan, executor, clock, guard, journal) -> Report` runs the plan through four seams:
  process execution, time, safety guards and the journal. It stops at the first hard failure.
- Verdicts are `pass`, `fail(product)`, `fail(harness)` or `environment`. Environment is never a
  pass and exits `75`; product exits `1`, harness `2`, a bad plan `64`.
- The journal is JSON Lines with `schema: 1` on every record. It records the resolved inputs for
  each finished stage, so #160 can key stored verdicts and #161 can resume.

```sh
# Pure plan; works on Linux.
cargo run -p glance-gate -- dry-run
cargo run -p glance-gate -- plan --json

# Real run; macOS only because it starts the virtual session.
cargo run -p glance-gate -- run --journal target/glance-gate/run.jsonl
```

The hidden Gate stage table is in `src/catalog.rs` and mirrors
`scripts/vsession-mac-gate.sh`, `scripts/vsession-soak.sh` and the hidden memory stage of
`scripts/verify-release-gate.sh`. The coverage fixture in `tests/fixtures/` is the independent
data the test compares against.
