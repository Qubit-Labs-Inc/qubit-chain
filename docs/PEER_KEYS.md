# Rehearsing an independent gossip key

This is an opt-in operator configuration for a private rehearsal network. It changes the authenticated gossip identity and the peer that counts toward connectivity. The validator's registry key, signed votes, reward address, slashing history and signing journal keep their existing meanings. Production consensus rotation remains disabled. Bootstrap still loads the authority secret. A compromised validator host can still access it.

## Provision the keys

Use an existing file-backed rehearsal validator. Keep its data directory, authority key and any staged consensus key in place. Generate a fresh key in a private directory. Run each inspection on the machine that holds that key.

```sh
umask 077
qubit-node key generate --key-file gossip.key
qubit-node key inspect --key-file validator.key
qubit-node key inspect --key-file gossip.key
```

Each inspection prints one public node ID on stdout and a short fingerprint on stderr. Verify both full IDs with the operator over an authenticated channel. Keep private files owner-only. The existing key format stores unencrypted seeds. Key generation refuses existing paths and does not repair a partial write. Back up private files securely and check the restored public IDs offline. Never start two validators with the same authority.

## Coordinate the switch

1. Write one line per changed validator to a trusted public configuration file. Put the authority's original node ID first, a space, then the new gossip node ID. Both are 64 hex characters. Blank lines and comments starting with `#` are allowed. Use a separate file per network. Protect its integrity like the genesis configuration. It carries no signature, expiry or on-chain revocation.
2. Distribute the same verified file to all nodes. Add `--peer-bindings /path/to/pins` to each command. Only mapped validators also add `--peer-key-file /path/to/gossip.key`. All explicit role files must already exist. Index-based bootstrap peers follow the mapping. Update any explicit node ID seeds separately.
3. Coordinate a stopped rehearsal network restart. Stale pins can prevent finality. Confirm the new ID in the startup log, unchanged seats and matching finalized hashes across nodes. Unmapped validators retain their original IDs.
4. To replace a peer key, replace its target in every copy and restart with the new key and updated seeds. For rollback, restore the prior verified configuration and corresponding uncompromised key on the same data directory. Never rewind the signing journal.

## Automated check

Build with `cargo build --release --locked -p qubit-node` and run `python3 scripts/rehearse-peer-keys.py`. Leave four loopback ports free at each of 33000, 34000, 35000 and 36000. The script generates a disposable genesis, rejects a mismatched peer file, starts one mapped validator and three legacy identities, then changes the mapped key and restarts on the same data. It checks seat continuity, certificate participation and agreement on block hashes and state roots.
