# Offline rotation and recovery rehearsal

Rotation transactions are for the [disposable rotation fixture](VALIDATOR_ROTATION.md). No activation is scheduled. Do not change live validator settings. These commands neither contact a node nor broadcast a transaction.

## Establish public inputs

Use separate workspaces for the incoming signer and the authority. Keep each private key with its owner. On each key's machine, export a single public record using the original key file. For example, on the authority machine run the following in a fresh directory.

```bash
umask 077
qubit-node key export-pubkey --id 0 --key-file authority.key > authority.pub
```

Use the same command with the incoming key and save its public record as `incoming.pub`. Keep independent, authenticated copies of these exports for recovery. The zero here is a file row index. It has no effect on the validator seat.

Both parties should compare the full public keys through an independent trusted channel. Confirm the chain ID, current active signer, rotation generation and first block of the next epoch from agreed finalized history. For the first rotation use `authority.pub` as the current signer and generation zero. For later rotations use the current signer's archived public export and the confirmed generation. The current secret is unnecessary.

On each machine assemble this Bash array from independently verified inputs. The examples use shell variables so that fixture values cannot be mistaken for public network parameters.

```bash
context=(--chain-id "${CHAIN_ID:?}" --authority-pub authority.pub
         --current-pub "${CURRENT_PUB:?}" --incoming-pub incoming.pub
         --generation "${GENERATION:?}" --first "${FIRST_HEIGHT:?}")
```

## Exchange a proof and sign

On the incoming signer's machine, create the possession signature and transfer only the proof and public inputs to the authority.

```bash
qubit-node rotation prove "${context[@]}" --key-file incoming.key --out possession.sig
```

On the authority machine, confirm the authority account nonce and choose an explicit fee cap and tip in whole base units. The incoming signature covers the rotation context. The authority alone chooses and signs the transaction costs and nonce.

```bash
cost=(--nonce "${NONCE:?}" --fee-cap "${FEE_CAP:?}" --tip "${TIP:?}")
qubit-node rotation sign "${context[@]}" "${cost[@]}" \
  --proof possession.sig --key-file authority.key --out rotation.tx
```

On a separate verifier, reconstruct both arrays, then check the public transaction without a private key.

```bash
qubit-node rotation verify "${context[@]}" "${cost[@]}" --tx rotation.tx
```

Compare the reported transaction hash with the signing machine. Treat the signed transaction as ready to relay by anyone holding it. Offline verification checks the supplied intent and signatures. The chain still decides eligibility, epoch boundaries, reserved keys, balance, current nonce and inclusion. Recheck finalized state before retrying an uncertain submission. A changed epoch or signer requires a new proof.

## Restore a known backup

The existing key format stores unencrypted seeds. Use a protected offline machine and a private directory. Keep the authority off the validator host. Use a trusted public export retained separately from the backup. Run the following for each role with the corresponding public file.

```bash
qubit-node rotation check-backup --key-file backup.key --public-file incoming.pub
qubit-node rotation restore --key-file backup.key --public-file incoming.pub --out restored.key
```

Both commands compare the signing and KEM public keys and test signing, verification, encapsulation and decapsulation. Restore requires a new destination, then reloads and tests the restored material. On an I/O failure, isolate any partial file and retry with a fresh destination. Never use a failed output.

Key restoration does not recover the signing journals. Stop the old signer, establish exclusive control and preserve the latest trusted database and journals before a [delegated restart](PEER_KEYS.md). If journal continuity is uncertain, keep voting disabled. A restored copy of a compromised key remains compromised. Losing every copy of the authority prevents future authorization. These commands cannot recreate missing secrets.

## Repeat the checks

Run `cargo test --release --locked -p qubit-node --test offline_rotation` and `python3 scripts/rehearse-rotation.py` from a committed checkout. The second test uses disposable keys and local nodes on one machine. It exercises the file exchange without emulating physical isolation.
