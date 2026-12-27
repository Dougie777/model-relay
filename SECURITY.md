# Security policy

## Scope

This policy covers the software in this repository (`relayd`, `relay-worker`,
the wire protocol, the embedded dashboard) and the live network built on it
([openmytoken.com](https://openmytoken.com)).

In-scope examples:

- Authentication or authorization bypass (owner, guest, or worker credentials)
- Worker spoofing, or impersonating another owner's machines
- Leakage of prompt/response content beyond the documented, bounded in-memory
  window (see [docs/ADVANCED.md](docs/ADVANCED.md) → "Security notes")
- Credit/ledger manipulation: double-spend, replayed exchange records, gaming
  the speed bar or model normalization
- Supply-chain issues in worker auto-update (release manifest handling,
  SHA-256 verification, release binary serving)
- Dashboard session or management-API flaws

Out of scope:

- Denial-of-service through raw load against the live network — contact the
  maintainer first, don't just run it
- Findings that require physical access to a member's own machine
- Issues in third-party model servers (Ollama, LM Studio, vLLM, Strata, ...) —
  report those upstream

## Reporting a vulnerability

**Do not open a public issue for security vulnerabilities.**

Preferred channel: **GitHub private vulnerability reporting** — the **Security**
tab of this repository
(<https://github.com/Dougie777/model-relay/security/advisories/new>), if the
"Report a vulnerability" button is available. Draft advisories are visible
only to you and the maintainers.

If that channel is unavailable to you, reach the maintainer via
[github.com/Dougie777](https://github.com/Dougie777) with a minimal public
message and arrange a private channel **before** sharing any details.

Please include:

- Component and version (`relayd` / `relay-worker`, commit SHA or release)
- Reproduction steps or a proof of concept
- Impact assessment — what an attacker gains, and who is affected

We aim to acknowledge reports within a few days. Security fixes are deployed
out-of-cycle: the live network runs this software, and workers auto-update from
the relay's release manifest, so fixes propagate quickly once published.

## Supported versions

| Component | Supported |
|---|---|
| `relayd` | latest `main` and the current deployment |
| `relay-worker` | latest published release; older binaries self-update via `GET /api/worker-release` |

## Thank you

Security research that keeps an open compute network honest is welcome. Credit
will be given in the advisory unless you prefer anonymity.