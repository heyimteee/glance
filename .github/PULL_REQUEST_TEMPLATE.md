## Summary

Describe the change and why it is needed.

## Type of change

- [ ] Bug fix
- [ ] New feature / enhancement
- [ ] Documentation
- [ ] Tests / verification tooling
- [ ] Refactor / maintenance
- [ ] Release

## Verification

- [ ] `cargo fmt --all --check`
- [ ] Relevant Rust tests pass (`cargo test ...`)
- [ ] Relevant clippy checks pass (`-D warnings`)
- [ ] `./scripts/check-docs.sh`
- [ ] macOS-only or hidden-only checks run where required (do not run visible/away tests without explicit approval)

### Evidence

Include test output, screenshots or log excerpts here. Remove personal data, secrets and local machine paths.

## Checklist

- [ ] The change is focused and contains no unrelated edits.
- [ ] I read the relevant ADRs and updated any contract or documentation that changed.
- [ ] User-visible changes are recorded in `CHANGELOG.md` where appropriate.
- [ ] No generated evidence, secrets, credentials or personal data are included.
- [ ] Any `release.toml` ceiling change has an explicit owner decision and ADR 0006 amendment in this PR.
- [ ] Product and dev-only verification code remain separated (no harness flags in the shipped app).

## Related issues

Closes #
