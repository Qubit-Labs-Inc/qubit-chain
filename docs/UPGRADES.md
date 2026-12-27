# How upgrades work

## Testnet release for block 92,001

This build switches **qubit-testnet-1 to v3 at block 92,001**, expected around December 28–29, 2026 Central time at 5–6 seconds per block from height 57,182 on December 26. Block height controls the switch. Check the current height before updating. Qubit is an unaudited testnet and may be reset. Test coins have no value.

V3 enables signed upgrade proposals and stake-weighted readiness for later changes. This first switch requires operator coordination. It has no automatic cancellation. No v4 activation is scheduled by this release.

1. Confirm the release and height with the other operators before installing. Announce readiness and verify more than two-thirds of active power is ready. If coordination fails, agree on a replacement build before the boundary.
2. Build the announced commit with `cargo build --release --locked -p qubit-node` or verify the published binary checksum. The earlier build without an activation height cannot follow v3.
3. Stop the existing process, replace only the executable and restart the same service. Keep the current genesis, keys, database, signing journal and flags. Never sign with the same key twice or restore an older signing journal.
4. Check `curl -fsS localhost:12400/v1/upgrades` on the default local API. Look for `"v3_activation":92001`. The next version is 2 through finalized height 91,999 and 3 at finalized height 92,000. Check health and advancing heights before updating another machine.
5. If unable to update, stop the old validator **before** the boundary. If a validator kept signing on v2 after the switch, preserve the signing journal and check its last signed height before resuming. Never clear signing records to bypass a conflict.
6. After activation confirm a common finalized block hash and state root on multiple peers at height 92,001. Do not downgrade after v3 finalizes.

## Two kinds of release

**Compatible releases** fix bugs, close security holes, or make the node faster. They do not change what counts as a valid block. Old and new nodes keep agreeing, so each operator installs the release whenever they get to it. Nobody has to act at the same moment. Release notes say "compatible" and name what changed.

**Rule-changing releases** change what a valid block is: validation, fees, staking numbers, the layout of a vote. A node on the old rules and a node on the new rules disagree about the same block, so the chain would split if they ran side by side with no agreed switch-over point. These go behind an **activation height**.

## Activation heights

Every block header carries a protocol version. A node accepts a block only if its version is the one the node's schedule assigns to that block's height. A rule change is a new version with a first height, announced far enough ahead for validators to install the release before it.

A node that knows the schedule stops voting at a version it cannot execute. A legacy v2 binary has no entry for the first live upgrade. It will still expect v2 and may keep voting for v2 blocks. Operators must coordinate the first switch.

## First live upgrade

The launch schedule determines the chain ID. The schedule in each snapshot also contributes to that block's state root. Changing either at startup would invalidate existing commitments.

This release binds the first v3 height to the exact testnet chain ID. With 1,000 blocks per epoch, block 1,000 closes the first epoch and block 1,001 starts the next. The activation must be the first block of a later epoch. There is no local override or privileged node.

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

The rules below apply only after the coordinated v3 release. They cannot select the first v3 height.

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

A node restarting from the last v3 block repeats the migration when it verifies the first v4 block. Later restarts check the saved approval against the schedule and embedded manifest. Once v4 is active, validators can propose v5. Neither v4 nor v5 has a public activation height in this build.

### Repeat the mixed-binary rehearsal

On Linux with Rust, Python 3, Git and tar, run this from a checkout containing the merge of #21 and the v4 changes committed at HEAD.

```sh
python3 scripts/rehearse-v4.py
```

The script builds #21 and HEAD in temporary directories. Both disposable builds use v2 at genesis and v3 at block 251 with 250-block epochs. It uses development keys and loopback ports 33000–33003, 34000–34003, 35000–35003 and 36000–36003. Keep those ports free. The temporary binaries and state are removed on exit.

Four old processes start. Three restart one at a time on the new build and signal readiness. The fourth stays on v3 through block 750. The other three must finalize v4 blocks without it. The script checks the old validator's last block, balances after epoch settlement, a late upgrade using the same database, a second restart, and matching block hashes and state roots across the boundary. Normal consensus timeouts may delay individual blocks when the old proposer misses a turn.

## V5 draft for validator names and block time

V5 requires its own proposal under v4 with the SHA3-256 digest of [v5.manifest](../crates/qubit-core/src/state/v5.manifest). The first v5 block preserves the v4 approval, records the new approval, clears the completed round and initializes the name map and block time. Snapshot schema 14 and state root format 10 start here.

### Set or change a name after activation

Run on the validator's own host with its existing key file and local RPC address.

```sh
qubit-node wallet set-name --rpc "$RPC" --key-file "$KEY" --name North_1
```

A bonded, non-banned key can set its own name. The normal transaction fee comes from the liquid balance. No stake moves. Repeat the command with a different name to rename. An unchanged name is rejected. Labels are case-sensitive and contain 3–32 ASCII letters, digits, underscores, dots or hyphens. They can repeat across keys. The label follows the address through seat changes and disappears when the validator leaves the registry after withdrawal. Names are public and past values remain in block history.

### Time rules

A new proposal uses the proposer's Unix clock in milliseconds or the previous timestamp plus one millisecond, whichever is greater. The first v5 block starts a new time sequence. All v5 timestamps must be within UTC calendar years 2026–9999. Live validators refuse proposals over 30 seconds ahead of their own clocks. Keep clocks synchronized. A slow proposer can miss its turn and another validator can propose in a later round.

Certified history replays using only the header and the previous time committed in state. Replay never compares historical blocks to the local clock. There is no limit on elapsed time after an outage. Time is approximate and can lag. Heights still control rewards, unlocks, epochs and upgrades.

To exercise both transitions with disposable keys, run `python3 scripts/rehearse-v4.py --v5` from a committed checkout. The test registers the same label on two validators, renames one, restarts a node and compares timestamps, hashes and state roots across all four nodes.

## V6 secondary asset ledger

V6 has no preset activation height. It requires a proposal under v5 for the SHA3-256 digest of [v6.manifest](../crates/qubit-core/src/state/v6.manifest) and both stake-weighted readiness checks. A node lacking that release stops before executing the transition. No genesis change or chain ID change is required.

The last v5 block still uses schema 14 and root format 10. The first v6 block records the approval, retains earlier approvals, clears the completed vote and initializes an empty ledger for ID 1. The transition itself leaves native accounts, validator metadata and stake intact. Ordinary block processing still runs. Schema 15 and root format 11 append the ledger after validator metadata. Both commit total minted, total burned and sorted nonzero balances. Restoring a snapshot checks that balances sum to minted minus burned.

The new transaction uses tag 8. Its signed body contains a little-endian u32 asset ID, a 32-byte recipient and a positive little-endian u128 value. The native account supplies the nonce and pays fees in QBT. ID 0 and unknown IDs are invalid. A funded self-transfer charges the fee and consumes the nonce without moving assets.

There is no initial allocation, issuance transaction or live minting rule. Transfers require an existing balance, so a newly migrated chain cannot yet make a successful transfer. The wallet command for funded test fixtures follows.

```sh
qubit-node wallet send-asset --asset-id 1 --to "$RECIPIENT" --value 25 --rpc "$RPC" --key-file "$KEY"
```

Run `python3 scripts/rehearse-v4.py --v6` from a committed checkout to exercise all three governed transitions with disposable keys. Run `cargo test --release -p qubit-core v6_` for funded in-memory transfers, replay and migration checks.

## V7 signed liquidity operations

This draft requires a separate proposal under v6, the digest of [v7.manifest](../crates/qubit-core/src/state/v7.manifest) and both readiness checks. No height is configured. V7 initializes an empty pool for native QBT and asset 1. It preserves existing balances, approvals and chain identity. It creates no secondary units, so an unissued secondary asset cannot supply liquidity.

The v6 parent retains root format 11 and snapshot schema 15. Beginning with the activation block, root format 12 and schema 16 encode the pool before the secondary ledger. Native supply includes the native reserve. Secondary balances plus the secondary reserve must equal minted minus burned. Provider shares stay in the pool and cannot be transferred.

Tag 9 selects this fixed pair. The signed action byte and all parameters follow the tag. Amounts use little-endian u128 base units. The nonce and fee rules remain native. The sender must cover the fee before settlement, including withdrawals. Rejection consumes neither funds nor nonce.

| Action | Signed fields in order | Settlement |
| --- | --- | --- |
| 0 deposit | Maximum native, maximum secondary, minimum shares | Takes only the required proportional amounts, rounded up. Initial shares are the floor of the geometric mean, with 1,000 permanently locked. |
| 1 withdraw | Share count, minimum native, minimum secondary | Burns the signer's shares and rounds both payouts down. |
| 2 swap | Input byte (0 native, 1 secondary), input amount, minimum output, inclusive u64 deadline height | Output rounds down. The reserve product cannot decrease. This draft charges zero swap fee. |

The wallet requires explicit bounds. Examples for a funded development chain follow. Use a current block height to derive the deadline.

```sh
qubit-node wallet add-liquidity --rpc "$RPC" --key-file "$KEY" --max-native 100000 --max-secondary 100000 --min-shares 99000
qubit-node wallet swap --rpc "$RPC" --key-file "$KEY" --input native --amount 10000 --min-out 9090 --deadline "$HEIGHT"
qubit-node wallet remove-liquidity --rpc "$RPC" --key-file "$KEY" --shares 1000 --min-native 1000 --min-secondary 900
```

Run `python3 scripts/rehearse-v4.py --v7` with full Git history on Linux. It builds disposable v3, v6 and v7 binaries, accelerates epochs and gives one development account a synthetic balance in both v6-capable builds. The default run updates all four validators before v7. Each restarted validator must propose a new block that a peer also finalizes before the next restart. The run checks continuity of finalized blocks, both swap directions, withdrawal, fees, restart and agreement on state roots.

Add `--lag-v6` to keep one validator on v6 across the boundary. It must stop at the v6 parent, then catch up after updating. Having quorum allows progress but does not guarantee regular block intervals. Repeated selection of a missing proposer can cause a long pause. Check finalized heights and actual participation before restarting another validator. Never deploy these test builds or use production keys.

## V8 proposer retries

V8 requires a v7 proposal naming the digest of [v8.manifest](../crates/qubit-core/src/state/v8.manifest), followed by the usual two stake checks. No activation height is configured. The first v8 block records the approval in schema 17 and state root format 13. It preserves the existing validator set, accounts, assets and pool. Older snapshots and blocks retain their original formats and proposer rules.

At each height, the original stake-weighted draw selects the first proposer. For the next draw, set the previous winner's selection weight to zero in a temporary copy. Use the existing proposer hash with the zero-based draw index as its round argument and reduce the draw modulo the remaining power. Repeat until every positive-power seat appears once. Round r uses entry r modulo the order length. Votes always carry their original weight.

Nodes derive the same order even if they disagree about connectivity, restart, or jump ahead several rounds. The order is cached only for the current height. Normal round-zero proposals avoid building it. A retry builds at most 256 entries. Quorum, locks, round timeouts and timeout growth are unchanged.

Run `python3 scripts/rehearse-v4.py --v8` with full Git history on Linux. The local fixture uses 150-block epochs to put the upgrade at 2251. One validator stops at 2250. At 2252 the old draw selected its seat in three consecutive rounds. V8 must use seat 1 for the first retry. The rehearsal measures the timestamp gap, upgrades the lagging node, restarts another and compares the finalized chain and roots. Local timings do not predict a public network deadline. Multiple offline seats, slow messages and loss of quorum can still delay finality.
