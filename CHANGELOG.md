# Qubit node releases

## 0.4.1 — public testnet

Linux x86-64 GNU, glibc 2.34 or newer. Bootstrap sequence 3.
No protocol activation, database migration or testnet reset is required.
Keep the same genesis, validator key, signing journal and data directory.

- An active validator exactly one block behind can give live gossip one
  maintenance pass before fetching the block. Startup, stalled nodes,
  followers and larger gaps still recover immediately.
- Verified catch-up now preserves participation observations. Four new
  counters report deferrals, applied blocks and inclusion or omission
  in the next eligible commit. See [diagnostics](docs/VALIDATOR_TELEMETRY.md).
- Storage recovery experiments remain behind optional features. Normal
  nodes keep writing full snapshots. Signing and staking rules are unchanged.
- Automatic updates require a signed entry for the exact installed 0.4.0
  binary. Check progress and resumed signing after restart.

Qubit is unaudited. Testnet tokens have no value and the testnet may reset.

## 0.4.0 — public testnet

Linux x86-64 GNU, glibc 2.34+. Bootstrap sequence 2. Keep the
same data directory, validator key, genesis and signing journal. Back up
the existing installation and upgrade one validator at a time.

- Restore verified late precommits when the next proposer restarts. The
  node rechecks the saved votes against its tip and prunes them as the
  chain advances. A cache write failure logs a warning and leaves that
  extra vote in memory only. No new block validity or penalty rules.
- Monitor inclusion, omissions and late votes through five local metrics
  and optional timing logs. See [validator diagnostics](docs/VALIDATOR_TELEMETRY.md).
- Includes the earlier v4–v8 migrations, each subject to a separate vote.
  Peer identity separation and rotation tooling remain for rehearsals.
  Token CLI and read APIs are included. Issuance remains disabled on the
  public network. Do not enable rehearsal features on a validator.
- The unsigned candidate is for testing. Use an authenticated release for
  the public testnet. An automatic upgrade from 0.3.0 requires a signed
  entry matching the exact installed executable.

## 0.3.0 — public testnet

First versioned distribution, bootstrap sequence 1. Linux x86-64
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
