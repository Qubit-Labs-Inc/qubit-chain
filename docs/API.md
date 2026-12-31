# JSON API

Every node serves a small read-only JSON API over HTTP, for explorers, dashboards and scripts. It cannot change anything.

By default it listens on `127.0.0.1` at the RPC port plus 2000, so `http://127.0.0.1:12400` on a normal testnet node. Only programs on that machine can reach it. To offer it to others, put it behind your own web server, or start the node with `--api-addr 0.0.0.0:12400` and open the port. One address may hold 8 connections at a time.

You can run your tool beside any node. Block data agrees across synced nodes. Software version and local seat describe the responding node.

## Endpoints

| Request | Returns |
| --- | --- |
| `GET /v1/status` | Software version (`software_version`), active protocol version (`protocol_version`), chain id, latest block, epoch, fee and supply |
| `GET /v1/upgrades` | Finalized proposals, stake-weighted readiness and next protocol version |
| `GET /v1/blocks?limit=20&before=51000` | Blocks, newest first. Both values are optional. `limit` is at most 50; `before` pages back from that height |
| `GET /v1/blocks/<height>` | One block |
| `GET /v1/validators` | Everyone who has bonded stake |
| `GET /v1/accounts/<address>` | Balance and nonce. An address never used has a balance of 0 |

Every block returned is final. There are no reorganizations, so you never need to go back and correct one.

### Status

```json
{
  "software_version": "0.3.0",
  "chain_id": "af0b09be...",
  "height": 51597,
  "block_hash": "...",
  "oldest_block": 1598,
  "protocol_version": 2,
  "epoch_blocks": 1000,
  "next_epoch_height": 52000,
  "base_fee": "...",
  "min_bond": "...",
  "total_supply": "..."
}
```

### Block

```json
{
  "height": 50683,
  "timestamp": null,
  "hash": "...",
  "parent_hash": "...",
  "state_root": "...",
  "proposer_seat": 2,
  "proposer": "<address>",
  "proposer_id": "8c58e8bef811ef94",
  "signatures": 4,
  "transactions": [
    {
      "hash": "...",
      "type": "transfer",
      "from": "<address>",
      "to": "<address>",
      "amount": "101000000000000000000000",
      "nonce": 0,
      "fee_cap": "...",
      "tip": "0"
    }
  ]
}
```

Transactions include transfers, staking operations, upgrades and, from v5, `set_validator_name`. Only transfers have a `to`. Only transfers, bonds and unbonds have an `amount`. A naming transaction carries the new `name`. Other transactions return null in that field.

### Validator

```json
{
  "id": "40f18cd550f1b7e8",
  "name": null,
  "address": "...",
  "status": "active",
  "seat": 1,
  "voting_power": "100000000000000000000000",
  "bonded": "100000000000000000000000",
  "unbonding": "0",
  "missed_blocks": 0,
  "public_key": "..."
}
```

`status` is `active`, `pending` (bonded, waiting for the next epoch), `jailed` or `banned`. `seat` is null unless active. `missed_blocks` counts the current epoch.

The optional `name` is the current validator label. Unnamed validators return null. Two keys can use the same label. Always show the ID or address with it. To display old names at a historical height, index the naming transactions.

### Errors

A failed request returns `{"error": "<reason>"}` with code 400 (bad request), 404 (not found) or 500.

## Things to know before you build on it

- **Amounts are text, in base units.** One QBT is 10^18 base units. Use a big-integer type; a JavaScript number will round them.
- **Save the blocks you read.** Nodes delete blocks older than about 50,000. `oldest_block` is how far back this node can go. For a full history, start early and keep your own copy, or run your node with `--keep-blocks all` (it keeps what it still has and everything after).
- **Save the proposer too.** A block stores only a seat number, and seats are renumbered every epoch. The node can name the proposer for the current epoch and the one before; for older blocks `proposer` is null.
- **Identify validators by `address` or `id`, never by `name` or `seat`** or by the `--id` number a node was started with.
- Both block endpoints return `timestamp` as Unix milliseconds from v5 onward. Earlier blocks return null. Do not interpret a historical height as a date. The timestamp estimates proposal time, which may differ from finalization time.
- **There is no search by transaction hash or address history.** Build that index from the blocks.
- **The testnet may be reset.** If `chain_id` changes, start over.

### Upgrade readiness

`GET /v1/upgrades` returns the finalized `height`, `v3_activation` (the first v3 height configured in this build for this chain, otherwise null), `next_version`, `upgrade_required`, `proposal_target`, `total_power`, `required_power`, `scheduled` and `proposals`. Voting power is a decimal string in base units. The threshold uses the active set for the next block. The chain rechecks the incoming set at the boundary.

The target is null before v3 and while a winner is pending. Each proposal has an `id`, `proposer`, `version`, `release` digest, `first` height, `ready_power` and an array of validator addresses in `ready_validators`. The scheduled ID is provisional until the final boundary check. An unsupported next version sets `upgrade_required` to true.

Block transactions can have type `propose_upgrade`, `upgrade_ready` or `withdraw_readiness`. Their `upgrade` object contains the release, version and first height for proposals, or the proposal ID for signals and withdrawals. Other transactions return null for this field. See [upgrade rules](UPGRADES.md).

On v4-capable builds, `v4_approval` is null until the first v4 block finalizes. Afterward it contains `proposal` (the approved transaction hash), `release` (the protocol manifest digest) and `first` (the activation height). It survives subsequent rounds. A mismatched manifest sets `upgrade_required` even when the node recognizes the version number.

V5-capable nodes also return `v5_approval` with the same fields as `v4_approval`. It stays null until the first v5 block finalizes.

### V6 asset fields

- `GET /v1/upgrades` includes `v6_approval`, null until the transition finalizes.
- After activation, `GET /v1/accounts/<address>` adds `asset_balances`, keyed by decimal asset ID. Values are base-unit strings. An empty ledger returns `{"1":"0"}`. The existing `balance` field remains native QBT.
- Block transactions of type `asset_transfer` have a numeric `asset_id`, a recipient in `to` and a base-unit string in `amount`. Other types have a null `asset_id`.

### V7 pool fields

- `GET /v1/upgrades` includes `v7_approval`, null until the transition finalizes.
- `GET /v1/pool` returns 404 before activation. After activation, `native`, `secondary` and `total_shares` are decimal base-unit strings. The share total includes the permanent lock.
- After activation, account responses include `pool_shares` as a decimal string.
- Block transactions of type `add_liquidity`, `remove_liquidity` and `swap` expose the signed request under `pool`. Deposit fields are `max_native`, `max_secondary` and `min_shares`. Withdrawal fields are `shares`, `min_native` and `min_secondary`. Swap fields are `input` (native or secondary), `amount`, `min_out` and numeric `deadline`. Limits describe what the signer authorized. Actual settlement depends on reserves at execution.

### V8 upgrade receipt

`GET /v1/upgrades` includes `v8_approval` with the same fields as the v7 approval. It remains null until the first v8 block finalizes.

### Local update checks

`GET /v1/status` includes `local_seat`, the current local validator seat or
null for a follower. Blocks expose `signer_seats` from the locally stored
commit certificate. A missing signer in one certificate does not establish
an outage. Compare seats only inside the same epoch. See the
[opt-in updater](../deploy/update/README.md).

### User-issued tokens (offline rehearsal only)

The public testnet has no activation for these commands. On the synthetic
rehearsal chain after the v10 migration, create and send fixed-supply tokens
using the wallet CLI. Signing stays local. Submission uses the existing binary
RPC. The HTTP API remains read-only.

```sh
qubit-node wallet create-asset --name "Moon Token" --symbol MOON --decimals 2 --supply 1000000 --key-file "$KEY" --rpc "$RPC"
qubit-node wallet send-asset --asset-id "$ID" --to "$TO" --value 75 --key-file "$KEY" --rpc "$RPC"
```

Amounts are positive integer base units. With 2 decimals, 1000000 units
display as 10000 tokens and 75 units display as 0.75. Fees remain in QBT.
Names use 1–64 printable ASCII bytes with no outer spaces. Symbols use 2–12
uppercase ASCII letters or digits, begin with a letter and cannot be QBT.
Decimals range from 0 to 18. The signer receives the full supply.

- `GET /v1/assets?after=1&limit=20` returns an `assets` array in ascending ID order. The cursor is exclusive. Use the last returned ID for the next page. The limit is 1–50.
- `GET /v1/assets/<id>` returns `asset_id`, `creator`, `name`, `symbol`, `decimals`, `supply` and `fixed_supply`. The registry starts at ID 2.
- `GET /v1/assets/<id>/balances/<address>` returns `asset_id`, `address` and `balance`. An address with no holdings returns zero for an existing asset. ID 1 still uses the original secondary ledger.
- Supply and balances are decimal strings. Unknown or inactive assets return 404. Invalid IDs, addresses or pagination return 400.

A submission hash acknowledges receipt. Wait for finalization and check the
registry before sending. Names and symbols are nonunique. Identify an asset by
its chain and numeric ID. Never infer the assigned ID from a pending transaction.
The legacy accounts endpoint still reports ID 1 only.

Run the four-process test on loopback with
`cargo test -p qubit-node --release --locked --test token_network`.
It uses disposable development keys and temporary stores.
