# Contributing to model-relay

Thanks for your interest in improving the relay that powers
[openmytoken.com](https://openmytoken.com)! This document covers how to get
set up, what we look for in changes, and the house rules that keep the live
network safe.

## What this project is

`model-relay` is two Rust binaries:

- **`relayd`** — the hub. Accepts OpenAI-compatible chat requests, routes them
  to connected workers (owner-first, with preemption), and serves the embedded
  dashboard.
- **`relay-worker`** — the client. Runs on a machine with a local model server
  (Ollama, LM Studio, vLLM, Strata, ...) and dials the relay **outbound** over
  `wss://` — no port forwarding, NAT is fine.

Start with the [README](README.md) for the architecture diagram and quick
start, then the [docs/](docs/) directory:

- [How to add a worker](docs/HOW-TO-ADD-A-WORKER.md) — attach a machine to a
  running pool (downloads, flags, service install, troubleshooting)
- [How to set up a server](docs/HOW-TO-SETUP-A-SERVER.md) — run your own
  `relayd` hub
- [Strata node setup guide](docs/STRATA-NODE-SETUP-GUIDE.md) — GPU node
  running Qwen4-35B-A3B: tuned flags, benchmarks, pre-flight checklist
- [How tokens are earned & exchanged](docs/HOW-TOKENS-ARE-EARNED-AND-EXCHANGED.md)
  — the network's credit model in plain terms
- [Agent onboarding](docs/AGENT-ONBOARDING.md) — let an AI agent set up an
  account and register a machine
- [Advanced reference](docs/ADVANCED.md) — full endpoint table, worker
  self-update mechanics, security notes, systemd deployment, contribution/credit
  system internals
- [Thinking budget](docs/THINKING-BUDGET.md) — per-request reasoning caps

## Development setup

Requirements: **Rust 1.85+** (edition 2024). Everything else is `cargo`.

```bash
git clone https://github.com/Dougie777/model-relay
cd model-relay
cargo build --release          # relayd + relay-worker
cargo test                     # unit + end-to-end routing/priority tests
cargo clippy --all-targets     # lint gate
```

Useful layout:

| Path | What lives there |
|---|---|
| `src/` | `relayd`, `relay-worker`, wire protocol, scheduling, dashboard API |
| `static/` | the embedded dashboard served by `relayd` |
| `docs/` | the guides above — also served live at `openmytoken.com/docs/` |
| `deploy/` | hardened systemd unit for `relayd` |
| `examples/` | small usage examples |
| `.env.example` | server configuration template (copy to `.env`; never commit it) |

## House rules

These exist because a live network depends on this repo. Please follow them —
reviewers will ask for changes otherwise.

1. **Secrets never land in the repo.** `.env` and `data/` (owner registry, key
   registry, usage stats) are gitignored; keep it that way. Never paste API
   keys (`relay-…`), owner passwords, or `.env` contents into issues, PRs, or
   docs.
2. **Docs are product.** `README.md` is served live at
   `openmytoken.com/README.md`, and `docs/*.md` at `openmytoken.com/docs/`. If
   your change alters behavior, flags, endpoints, or the credit model, update
   the docs in the same PR so the live network never drifts from GitHub.
3. **The wire protocol is additive-only.** Workers and relays of different
   versions must interoperate (see the `protocol` field and optional-frame
   handling in `src/protocol.rs` and [docs/ADVANCED.md](docs/ADVANCED.md)).
   Never break an existing frame; new *optional* fields are fine.
4. **Routing/priority/credit changes need tests.** `cargo test` includes
   end-to-end routing and priority tests; keep them passing and add coverage
   for new scheduling behavior.
5. **Version bumps are deliberate, releases are operator-only.** Worker
   binaries are published by server operators via the release manifest (see
   [docs/ADVANCED.md](docs/ADVANCED.md) → "Worker auto-update"). Bump the
   version in `Cargo.toml` when your change is meant to ship; don't publish
   binaries yourself.
6. **No force-pushes to `main`.** Normal commits only — history stays intact.
7. **Big changes start as a discussion.** Anything that changes process logic,
   the credit model, or the protocol shape should open an issue or
   [Discussion](https://github.com/Dougie777/model-relay/discussions) first so
   the design can be agreed before code is written.

## Submitting a pull request

1. Fork and create a branch from `main` (`fix/…`, `feat/…`, `docs/…`).
2. Make the change; keep commits focused.
3. Run `cargo test` and `cargo clippy --all-targets` — both must be clean.
4. Open a PR against `main` and fill in the PR template: what/why, areas
   touched, checklist. Link any issue it closes (`Closes #123`).
5. Expect review. Docs-only and small fixes merge quickly; protocol,
   scheduling, or credit-system changes get extra scrutiny and need a test
   plan in the PR description.

## Reporting bugs & asking for features

Use the issue templates (bug report, feature request, worker/setup help).
For anything security-sensitive, see [SECURITY.md](SECURITY.md) — **do not**
file it as a public issue.

## Code of conduct

This project follows the [Contributor Covenant](CODE_OF_CONDUCT.md). Be kind,
assume good faith, and keep critique technical.