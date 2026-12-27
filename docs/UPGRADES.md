# How upgrades work

The first live upgrade is in development. **No activation is scheduled for qubit-testnet-1.** It is an unaudited testnet and may still be reset. Operators have nothing to change now.

## Two kinds of release

**Compatible releases** fix bugs, close security holes, or make the node faster. They do not change what counts as a valid block. Old and new nodes keep agreeing, so each operator installs the release whenever they get to it. Nobody has to act at the same moment. Release notes say "compatible" and name what changed.

**Rule-changing releases** change what a valid block is: validation, fees, staking numbers, the layout of a vote. A node on the old rules and a node on the new rules disagree about the same block, so the chain would split if they ran side by side with no agreed switch-over point. These go behind an **activation height**.

## Activation heights

Every block header carries a protocol version. A node accepts a block only if its version is the one the node's schedule assigns to that block's height. A rule change is a new version with a first height, announced far enough ahead for validators to install the release before it.

A node that knows the schedule stops voting at a version it cannot execute. A legacy v2 binary has no entry for the first live upgrade. It will still expect v2 and may keep voting for v2 blocks. Operators must coordinate the first switch.

## First live upgrade

The launch schedule determines the chain ID. The schedule in each snapshot also contributes to that block's state root. Changing either at startup would invalidate existing commitments.

A future release can bind a first v3 height to the exact testnet chain ID. With 1,000 blocks per epoch, block 1,000 closes the first epoch and block 1,001 starts the next. The activation must be the first block of a later epoch. There is no local override or privileged node.

1. Replay through the last v2 block using the original schedule. The epoch closes under v2.
2. Propose and verify the next block as v3. Verify its parent commit against the previous validator set.
3. Record the v3 entry on a copy of the state before processing that block's transactions. Initialize an empty proposal and readiness record. Normal block effects still apply.
4. Commit the copy only if the block passes all checks. A rejected block leaves the parent untouched.
5. On restart or checkpoint sync, require the schedule appropriate to the finalized height. A node replaying from an older snapshot executes the same transition.

The launch state and all v2 blocks retain state root format 7 and snapshot schema 11. The first v3 block uses state root format 8 and schema 12. A node can still replay from a v2 snapshot. A v2 binary cannot read the new snapshot. The release must retain the historical activation for replay.

## Notice

For a rule-changing release:

1. The release and its notes are published at least **14 days** before the activation height on a public network (the testnet may use less).
2. The notes give the activation height, the date it is expected (blocks come about every 6 seconds), what changes, and what operators must do.
3. Validators confirm in public that they are ready. Voting power is public, so anyone can add up how much is ready.
4. The activation height is not confirmed unless more than two-thirds of the voting power has said it is ready. Below that, the chain would stall or split at the switch-over.

Compatible releases need no notice period. Security fixes may ship at once and be explained afterwards.

## What nobody can do

No one can force a validator to upgrade. A permissionless network follows the rules that more than two-thirds of the voting power runs. Qubit Labs publishes releases and proposes activation heights, and it has no way to impose them.

## Before the first activation

Rehearse a rolling upgrade on a disposable network using separate test keys. Include an old validator, a late joiner, a restart on each side of the boundary, and a pruned peer. Verify matching finalized hashes, validator sets and balances. Check that insufficient upgraded stake cannot finalize the new version. Readiness is currently an operator check. There is no automatic cancellation if readiness falls after the release ships.

If operators lose quorum, stop and compare the last finalized height and hash before recovering. Never run a validator key on two machines or roll a signer back across a finalized upgrade. Preserve signing journals. Once v3 finalizes, recovery must follow that history.

Any reset will be announced in advance.

## Proposals under v3 (draft)

The rules below apply only after the coordinated v3 release. They cannot select the first v3 height. The public testnet has no activation scheduled.

An active validator can propose the next version once per proposal epoch. Several alternatives can compete. The signed transaction names v4, a nonzero 32-byte release manifest digest and the first block of the epoch after the confirmation epoch. Its transaction hash is the proposal ID. Proposing does not signal readiness. Every operation uses the validator's usual transaction nonce, chain ID and fees.

Each validator can signal for one proposal at a time. To switch, withdraw the original signal first. A signal stays with the validator's address when seats change. A newly seated validator starts without a signal. Banned keys cannot contribute. Readiness is an operator declaration. It does not prove a binary is installed, download code or guarantee that a node will remain online.

The following example uses 1,000-block epochs on a **disposable v3 network**.

| Height | Decision |
| --- | --- |
| 2,001–3,000 | Validators propose releases for 4,001 and signal readiness. |
| 3,000 | Count readiness using the voting power of the set closing this epoch and again using the set about to start. Both counts must exceed two-thirds of their respective total power. Only a qualifying proposal survives. |
| 3,001–4,000 | The surviving proposal has a full confirmation epoch. Validators can signal or withdraw. If no proposal qualified, the next proposal round opens instead. |
| 4,000 | Repeat both counts. Failure clears the proposal and signals. Success commits the version change at 4,001. |
| 4,001 | A node without support for the new rules stops voting. Its health endpoint returns HTTP 503. |

The denominator includes offline validators. Voting power follows the consensus caps. Exactly two-thirds fails. One address can support only one candidate, so two different proposals cannot both pass. If eligible voting power declines after the final check, operators must recover quorum under the committed rules.

### Operator interface for isolated rehearsals

Read `GET /v1/upgrades` on the local node. Confirm the chain ID separately with `GET /v1/status`. Check the exact release manifest, proposal ID and height against the announced release before signaling. A v3-only node or a v4 build with a different manifest will stop before the first v4 block.

The following forms use the existing validator key on its own machine. The variables refer to the local RPC address, the existing key file, the manifest digest, the API's proposal target and the finalized proposal transaction hash.

```sh
qubit-node wallet propose-upgrade --rpc "$RPC" --key-file "$KEY" --version 4 --release "$DIGEST" --first "$TARGET"
qubit-node wallet ready --rpc "$RPC" --key-file "$KEY" --proposal "$ID"
```

To withdraw before the final count, submit the following transaction and verify it finalized.

```sh
qubit-node wallet withdraw-readiness --rpc "$RPC" --key-file "$KEY" --proposal "$ID"
```

The epoch rules above are a draft for testnet review. They do not enforce a calendar notice period. Public release coordination still follows the notice policy above.

## First v4 migration

The v4 proposal must name the SHA3-256 digest of the exact bytes of [v4.manifest](../crates/qubit-core/src/state/v4.manifest), including its final LF. This identifies the protocol rules across platforms. Operators must still verify the software they install. The network never downloads or installs an executable.

The last v3 block includes ordinary epoch settlement and commits the schedule. It still uses snapshot schema 12 and root format 8. At the first v4 block the node checks the scheduled proposal, height, version and digest. On a working copy it replaces the completed round with a permanent approval record containing the proposal ID, release digest and first height. The migration leaves all other state intact. Normal block processing then continues. The resulting state uses schema 13 and root format 9.

A node restarting from the last v3 block repeats the migration when it verifies the first v4 block. Later restarts check the saved approval against the schedule and embedded manifest. Future rounds can propose v5. **This build cannot execute v5.**

### Repeat the mixed-binary rehearsal

On Linux with Rust, Python 3, Git and tar, run this from a checkout containing the merge of #21 and the v4 changes committed at HEAD.

```sh
python3 scripts/rehearse-v4.py
```

The script builds #21 and HEAD in temporary directories. Both disposable builds use v2 at genesis and v3 at block 251 with 250-block epochs. It uses development keys and loopback ports 33000–33003, 34000–34003, 35000–35003 and 36000–36003. Keep those ports free. The temporary binaries and state are removed on exit.

Four old processes start. Three restart one at a time on the new build and signal readiness. The fourth stays on v3 through block 750. The other three must finalize v4 blocks without it. The script checks the old validator's last block, balances after epoch settlement, a late upgrade using the same database, a second restart, and matching block hashes and state roots across the boundary. Normal consensus timeouts may delay individual blocks when the old proposer misses a turn.
