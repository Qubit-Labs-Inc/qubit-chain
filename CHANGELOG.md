# Qubit node releases

## 0.3.0 — unreleased testnet candidate

First planned versioned distribution, bootstrap sequence 1. Linux x86-64
GNU, glibc 2.34 or newer. The optional updater needs systemd and Python 3.10+.
Qubit is unaudited. The testnet may reset and its tokens have no value.

- Install once on a synced qubit-testnet-1 v3 node. The build also supports
  v4 through v8, each subject to a separate proposal and readiness check.
- v4 records the migration approval. v5 adds validator names and real block
  timestamps. v6 adds secondary transfers and v7 adds pool operations. Both
  start empty. v8 changes proposer selection on retries.
- Opt in to signed updates with restart checks. A failed recovery pauses
  updates for inspection. Keep the existing data directory and signing journal.
- Check software with `qubit-node --version` or `GET /v1/status`.
  See [installation and recovery](deploy/update/README.md).

## Historical milestones

These labels are retrospective. Neither was published as a tagged release.

- 0.2.0 — v3 deployment line (88108ce), live activation at block 92,001.
- 0.1.0 — initial testnet era, including the pre-v3 code at cdd84e7.
