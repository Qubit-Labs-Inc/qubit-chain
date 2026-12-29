# Validator signer rotation proposal

Status: offline proof for [issue #29](https://github.com/Qubit-Labs-Inc/qubit-chain/issues/29). Candidate transactions are for rehearsal only. No activation height or operator action. Keep using your existing validator key.

The original registry key would retain authority over stake and signer changes. The current consensus signer would have no independent power to appoint its successor. On the first rotation the authority and current signer are the same key. Later the operator could keep the authority offline. Losing that authority still prevents future rotations. This design does not change account ownership, network identity or KEM keys.

## Offline exchange

Both operators must independently confirm the chain, registry authority, current signer, current generation (initially zero), target epoch start height and incoming public key. Each signs locally. Only signatures and public material need to move between machines. A verifier reconstructs the context independently of the submitted proof.

The signing message concatenates the following fields without padding or length prefixes. All keys are raw ML-DSA-65 public keys.

| Field | Encoding |
| --- | --- |
| Domain | ASCII `qubit/validator-signer-rotation`, no terminator |
| Format, suite, role | Three bytes. Format 1, suite 1 for ML-DSA-65, role 1 for authority or 2 for incoming signer |
| Chain ID | 32 bytes |
| Authority, current signer | 1,952 bytes each |
| Current generation, effective height | Two little-endian unsigned 64-bit integers |
| Incoming signer | 1,952 bytes |

The 8,572-byte proof contains the format and suite bytes, incoming key, authority signature and incoming signature in that order. Each signature occupies 3,309 bytes. The proof carries no height or generation. Verification only establishes agreement on the supplied context. Repeated verification against an unchanged context will succeed.

## Before any activation

- Define the fee, submission deadline, duplicate handling, cancellation and key reuse policy. Reject an incoming signer already assigned or pending elsewhere.
- Commit pending assignments and generations in the state root and snapshots. Enforce a future epoch boundary and consume a generation once. Account for the proof size in admission limits.
- Preserve the registry identity for voting weight, rewards, names, vesting and slashing. Use the signer assignment at the signed height for parent commits and historical evidence.
- Rehearse the last old-key block, first new-key block, restart, checkpoint sync and replay. Keep signing journals intact and verify that an old signer cannot vote for the new epoch.
- Review the authority model and agree on a protocol version through the [upgrade process](UPGRADES.md).

## Signed transaction rehearsal

The provisional body uses tag 32, an eight-byte little-endian effective height and the fixed proof. The authority signs the transaction including nonce, fee cap and tip. Only the next settled epoch can switch signers. The closing block still uses the old assignment. An incoming key cannot be a registry key or an earlier replacement.

Run `cargo test --locked --release -p qubit-core --lib view_tests::rotation`. Live admission remains disabled. The preview checks the supplied pre-transaction state without consuming fees or a nonce.

## Persistence and accountability rehearsal

The candidate root commits the existing state root and every scheduled assignment, including pending changes. Records are sorted by original authority and effective height. The history length determines the next generation. A separate redb record stores the base state and history together. On reopen, supply the expected candidate root independently. Restore rejects mismatched roots, duplicate signers, malformed records and noncanonical order.

For double signing, verify the vote pair against the signer assigned to that seat at the offence height. Charge the corresponding registry owner and record the original evidence hash. The same ban and stake burn rules apply on both sides of the boundary. The existing active-set retention window still applies.

Run `cargo test --locked --release -p qubit-storage rotation` for the disk restart test. The rehearsal record is isolated from finalized blocks, signing journals and live chain snapshots. Live activation still needs a protocol migration, atomic block settlement, checkpoint integration, bounded history and signer reservation checks when bonding.

## Canonical execution fixture

Run `cargo test --locked --release -p qubit-core --lib canonical_rotation`. This exercises the normal block transition, certificate verification, checkpoint and chain snapshot code. The fixture uses provisional v9 on the unit-test chain only. Node builds retain schema 17 as their latest supported schema. No public activation or release digest has been assigned.

The fixture votes through v8 and schedules the candidate rules for block 141. It submits the signed rotation in that block, charges the authority once, and keeps the old signer through block 150. Block 151 carries the old parent certificate and requires the new signer for its own seat. Proposer payments, staking identity and penalties remain attached to the registry authority.

The candidate state root uses format 14 and snapshot schema 18. Both include an ordered list of authority, effective height and signer records after the pool. The fixture caps history at 1,024 records across all validators. A fully withdrawn authority retains its mapping until it leaves both retained validator sets. While reserved, a signer cannot bond independently.

Before proposing a release, decide production retention and key reuse policy, review resource limits, and exercise operator key handoff, signing journals, peer identification and multi-node restart with real binaries. No operator should replace a live key based on the fixture.

## Four-node handoff rehearsal

Run `python3 scripts/rehearse-rotation.py` from a committed checkout on Linux with Rust and Python 3. Leave the four loopback ports in each range starting at 33000, 34000, 35000 and 36000 free. The script builds two disposable copies of HEAD. Only the second copy accepts the fixture upgrade. Neither binary is a release artifact. The harness runs the [offline commands](OFFLINE_ROTATION.md) as separate processes in one temporary directory and checks the transaction hash before and after fixture relay. Only the temporary build contains the relay command.

The node loads an optional existing validator key file with `--consensus-key-file`. It will only select that signer when the finalized state assigns it to the original authority’s seat. By default the original key also identifies the peer. A [separate peer key](PEER_KEYS.md) changes transport identity only. Normal startup still requires the authority online. The fixture also exercises a delegated restart with `--offline-authority`. The staged key file must remain available across restarts. Do not replace the original key, change the data directory, copy the database to a second signer, or erase the journal.

The rehearsal upgrades a lagging validator, compares hashes and roots across the boundary, and restarts the rotating validator three times on its existing data directory. With no matching signer it must follow without a seat. The second restart verifies a proposal with the staged key. The final restart switches the peer mapping on all four nodes. The rotating validator rejects a wrong signer, then uses the assigned signer and an independent peer key without loading its authority secret. It must propose and sign a fresh block observed by a peer. The journal test separately verifies that switching keys preserves earlier vote and proposal decisions. Production activation remains disabled.
