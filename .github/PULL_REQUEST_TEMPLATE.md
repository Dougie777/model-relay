## Summary

<!-- One or two sentences: what does this PR change, and why? -->

Closes #<!-- issue number, if any -->

## What changed

<!-- Bullet list of the concrete changes. Reference files where useful. -->

-

## Areas touched

<!-- Check all that apply -->

- [ ] `relayd` (server / routing / scheduling)
- [ ] `relay-worker` (client / auto-update)
- [ ] Wire protocol (`src/protocol.rs`) — **additive-only; must stay interoperable**
- [ ] Dashboard (`static/`)
- [ ] Docs (`README.md`, `docs/`) — remember these are served live at openmytoken.com
- [ ] Deploy / packaging (`deploy/`)
- [ ] Tests only
- [ ] No code change (docs/typo/CI)

## Testing

<!-- How did you verify this? cargo test / clippy output, manual runs against a
     local relayd + worker, etc. -->

- [ ] `cargo test` passes
- [ ] `cargo clippy --all-targets` clean
- [ ] Manual verification described above

## Credit-model / scheduling impact

<!-- If this touches routing, priority, preemption, or the contribution ledger:
     describe the behavioral change and how it was tested. These get extra
     review. Write "n/a" otherwise. -->

## Checklist

- [ ] No secrets committed (`.env`, `data/`, API keys, passwords)
- [ ] Docs updated if behavior, flags, endpoints, or the credit model changed
- [ ] Wire protocol changes are additive-only (old workers/relays still interoperate)
- [ ] `Cargo.toml` version bumped only if this is meant to ship as a release
- [ ] Commits are normal (no force-push history rewrite)