use super::*;
use crate::state::{upgrade_tests, upgrades};
use crate::validator_keys::dev_validator_keypair;
use crate::{ChainSnapshot, CoreError, Decode, Encode, SignedTransaction, StateMachine};
use crate::{Transaction, TxBody, ADDRESS_LEN};

const A: Address = Address([1; ADDRESS_LEN]);
const B: Address = Address([2; ADDRESS_LEN]);

fn example() -> Metadata {
    Metadata {
        name: "Example Token".into(),
        symbol: "EX1".into(),
        decimals: 9,
    }
}

#[test]
fn duplicate_labels_do_not_share_balances() {
    let mut tokens = TokenRegistry::default();
    let first = tokens.create(A, example(), Amount::MAX).unwrap();
    let second = tokens.create(B, example(), 42).unwrap();
    assert_eq!((first, second), (2, 3));
    assert_eq!(tokens.0[&first].creator, A);
    assert_eq!(tokens.0[&first].metadata, example());
    let untouched = tokens.0[&second].clone();

    tokens.transfer(first, A, A, Amount::MAX).unwrap();
    tokens.transfer(first, A, B, Amount::MAX).unwrap();
    assert!(!tokens.0[&first].ledger.balances.contains_key(&A));
    tokens.transfer(first, B, A, 1).unwrap();
    let ledger = &tokens.0[&first].ledger;
    assert_eq!(ledger.balance(A), 1);
    assert_eq!(ledger.balance(B), Amount::MAX - 1);
    assert_eq!(ledger.supply(), Amount::MAX);
    assert_eq!(tokens.0[&second], untouched);
}

#[test]
fn invalid_creation_never_consumes_an_id() {
    let mut tokens = TokenRegistry::default();
    for symbol in ["", "X", "QBT", "qbt", "A B", "1X", "ABCDEFGHIJKLM"] {
        let mut meta = example();
        meta.symbol = symbol.into();
        assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    }
    for name in ["", " A", "A ", "A\nB", "🪙", &"a".repeat(65)] {
        let mut meta = example();
        meta.name = name.into();
        assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    }
    let mut meta = example();
    meta.decimals = 19;
    assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    let zero = Error::Accounting(AssetError::ZeroAmount);
    assert_eq!(tokens.create(A, example(), 0), Err(zero));
    assert_eq!(tokens, TokenRegistry::default());
    assert_eq!(tokens.create(A, example(), 1), Ok(2));
}

#[test]
fn rejected_transfers_leave_all_assets_unchanged() {
    let mut tokens = TokenRegistry::default();
    let id = tokens.create(A, example(), 5).unwrap();
    let other = tokens.create(B, example(), 10).unwrap();
    let before = tokens.clone();
    for unknown in [0, SECONDARY_ID, other + 1] {
        let result = tokens.transfer(unknown, A, B, 1);
        assert_eq!(result, Err(Error::UnknownAsset));
    }
    let zero = Error::Accounting(AssetError::ZeroAmount);
    let short = Error::Accounting(AssetError::InsufficientBalance);
    assert_eq!(tokens.transfer(id, A, B, 0), Err(zero));
    assert_eq!(tokens.transfer(id, A, B, 6), Err(short));
    assert_eq!(tokens.transfer(id, B, B, 1), Err(short));
    assert_eq!(tokens.transfer(other, A, B, 1), Err(short));
    assert_eq!(tokens, before);
}

#[test]
fn last_id_is_usable_once_without_wrapping() {
    let mut tokens = TokenRegistry::default();
    let id = tokens.create(A, example(), 1).unwrap();
    let token = tokens.0.remove(&id).unwrap();
    tokens.0.insert(u32::MAX - 1, token);
    assert_eq!(tokens.create(B, example(), 2), Ok(u32::MAX));
    let before = tokens.clone();
    assert_eq!(tokens.create(A, example(), 3), Err(Error::Exhausted));
    assert_eq!(tokens, before);
}

fn parent() -> StateMachine {
    let mut sm = upgrade_tests::token_parent(upgrades::v10_release(), 3);
    let key = dev_validator_keypair(5);
    let sender = Address::from_public_key(&key.public.0);
    sm.insert_account(sender, crate::Account::new(1_000));
    sm.base_fee = 10;
    // The scheduled parent already reports the next version. The receipt
    // must still be absent until migration commits the empty registry.
    let early = signed(&sm, 0, create());
    assert!(sm.validate_transaction(&early, sm.tx_context(161)).is_err());
    sm
}

fn fixture() -> StateMachine {
    let mut sm = parent();
    sm.migrate_for_block(161).unwrap();
    sm
}

fn signed(sm: &StateMachine, nonce: u64, body: TxBody) -> SignedTransaction {
    let kp = dev_validator_keypair(5);
    let tx = Transaction {
        sender: kp.public.0,
        nonce,
        fee_cap: 10,
        tip: 0,
        body,
    };
    let signature = kp.sign(&tx.signing_bytes(sm.chain_id())).0;
    SignedTransaction { tx, signature }
}

fn create() -> TxBody {
    TxBody::CreateAsset {
        metadata: example(),
        supply: 500,
    }
}

fn send(value: Amount) -> TxBody {
    TxBody::AssetTransfer {
        asset_id: 2,
        recipient: B,
        value,
    }
}

#[test]
fn signed_creation_survives_snapshot_and_transfer_after_restart() {
    let mut sm = fixture();
    let tx = signed(&sm, 0, create());
    let owner = Address::from_public_key(&tx.tx.sender);
    let initial = sm.account(&owner).unwrap().balance;
    let ctx = sm.tx_context(161);
    let mut wire = Vec::new();
    tx.encode(&mut wire);
    let (decoded, n) = SignedTransaction::decode(&wire).unwrap();
    assert_eq!(n, wire.len());
    assert_eq!(decoded, tx);
    sm.validate_transaction(&decoded, ctx).unwrap();
    sm.apply_transaction(&decoded, ctx).unwrap();
    assert_eq!(sm.asset_balance(2, owner), Some(500));
    let root = sm.state_root();
    let mut different = sm.clone();
    different.issued.0.get_mut(&2).unwrap().metadata.decimals = 8;
    assert_ne!(different.state_root(), root);

    let payment = signed(&sm, 1, send(75));
    let snapshot = ChainSnapshot::new(
        161,
        [7; 32],
        sm.export_snapshot(),
        vec![],
        vec![payment.clone()],
    );
    let mut bytes = Vec::new();
    snapshot.encode(&mut bytes);
    let restored = ChainSnapshot::decode(&bytes).unwrap();
    assert_eq!(restored, snapshot);
    let keys = sm.validator_set().clone();
    let mut resumed = StateMachine::from_snapshot(keys, restored.state).unwrap();
    resumed.validate_upgrade_history(161).unwrap();
    assert_eq!(resumed.state_root(), root);
    assert!(matches!(
        resumed.apply_transaction(&tx, ctx),
        Err(CoreError::InvalidNonce { .. })
    ));
    let next = resumed.tx_context(162);
    resumed
        .apply_transaction(&restored.mempool[0], next)
        .unwrap();
    sm.apply_transaction(&payment, next).unwrap();
    assert_eq!(resumed.state_root(), sm.state_root());
    assert_eq!(resumed.asset_balance(2, owner), Some(425));
    assert_eq!(resumed.asset_balance(2, B), Some(75));
    assert_eq!(resumed.asset_supply(2), Some(500));
    assert_eq!(resumed.account(&owner).unwrap().balance, initial - 20);
    assert_eq!(resumed.account(&owner).unwrap().nonce, 2);
    let second = signed(&resumed, 2, create());
    resumed.apply_transaction(&second, next).unwrap();
    assert_eq!(resumed.asset_balance(3, owner), Some(500));
    assert_eq!(resumed.asset_balance(2, owner), Some(425));
    bytes.push(0);
    assert!(ChainSnapshot::decode(&bytes).is_err());
}

#[test]
fn activation_block_rolls_back_and_checkpoint_binds_token_metadata() {
    use crate::state::view_tests::{block_at, certify};
    use crate::Checkpoint;

    let mut sm = parent();
    let keys = [0, 1, 2, 3].map(dev_validator_keypair);
    let signers = keys.iter().collect::<Vec<_>>();
    let mut previous = block_at(160);
    previous.header.protocol_version = upgrades::V9;
    previous.header.state_root = sm.state_root();
    certify(&sm, &mut previous, &signers);

    let mut block = block_at(161);
    block.header.protocol_version = upgrades::V10;
    block.header.timestamp = sm.last_timestamp_ms() + 1;
    block.header.prev_hash = previous.hash();
    block.last_commit_precommits = previous.commit_precommits;
    block.transactions.push(signed(&sm, 0, create()));
    let before = sm.export_snapshot();
    block.header.state_root = sm.preview_state_root_after_proposal(&block).unwrap();
    assert_eq!(sm.export_snapshot(), before);
    let mut bad = block.clone();
    bad.header.state_root[0] ^= 1;
    certify(&sm, &mut bad, &signers);
    assert!(matches!(
        sm.apply_block(&bad),
        Err(CoreError::InvalidStateRoot { .. })
    ));
    assert_eq!(sm.export_snapshot(), before);
    certify(&sm, &mut block, &signers);
    sm.apply_block(&block).unwrap();
    assert_eq!(sm.asset_supply(2), Some(500));
    let recover = |state| {
        StateMachine::from_checkpoint(
            sm.validator_set().clone(),
            sm.chain_id(),
            Checkpoint {
                height: 161,
                block_hash: block.hash(),
            },
            &block,
            state,
        )
    };
    let mut forged = sm.export_snapshot();
    forged.issued.0.get_mut(&2).unwrap().metadata.decimals = 8;
    assert!(recover(forged).is_err());
    let recovered = recover(sm.export_snapshot()).unwrap();
    assert_eq!(recovered.state_root(), sm.state_root());
}

#[test]
fn committed_snapshot_survives_reopen_and_aborted_payment() {
    use redb::{Database, ReadableDatabase, TableDefinition};

    // Exercise the storage format on disk without enabling the test-only
    // transaction type in validator builds.
    const META: TableDefinition<&str, &[u8]> = TableDefinition::new("meta");
    const KEY: &str = "chain_snapshot";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("issued.redb");
    let mut sm = fixture();
    let tx = signed(&sm, 0, create());
    sm.apply_transaction(&tx, sm.tx_context(161)).unwrap();
    let keys = sm.validator_set().clone();
    let save = |state: &StateMachine, height, commit| {
        let snap = ChainSnapshot::new(height, [7; 32], state.export_snapshot(), vec![], vec![]);
        let mut buf = Vec::new();
        snap.encode(&mut buf);
        let db = Database::create(&path).unwrap();
        let mut write = db.begin_write().unwrap();
        write.set_two_phase_commit(true);
        {
            let mut table = write.open_table(META).unwrap();
            table.insert(KEY, buf.as_slice()).unwrap();
        }
        if commit {
            write.commit().unwrap();
        } else {
            write.abort().unwrap();
        }
    };
    let reopen = |height| {
        let db = Database::open(&path).unwrap();
        let read = db.begin_read().unwrap();
        let table = read.open_table(META).unwrap();
        let data = table.get(KEY).unwrap().unwrap();
        let snap = ChainSnapshot::decode(data.value()).unwrap();
        assert_eq!(snap.finalized_height, height);
        let state = StateMachine::from_snapshot(keys.clone(), snap.state).unwrap();
        state.validate_upgrade_history(height).unwrap();
        state
    };
    save(&sm, 161, true);
    let before = sm.state_root();
    let payment = signed(&sm, 1, send(75));
    sm.apply_transaction(&payment, sm.tx_context(162)).unwrap();
    save(&sm, 162, false);
    let mut recovered = reopen(161);
    assert_eq!(recovered.state_root(), before);
    let ctx = recovered.tx_context(162);
    recovered.apply_transaction(&payment, ctx).unwrap();
    assert_eq!(recovered.state_root(), sm.state_root());
    save(&recovered, 162, true);
    let mut tip = reopen(162);
    assert_eq!(tip.asset_balance(2, B), Some(75));
    assert_eq!(tip.asset_supply(2), Some(500));
    assert!(tip.apply_transaction(&payment, ctx).is_err());
    assert_eq!(tip.state_root(), sm.state_root());
}

#[test]
fn signature_and_admission_failures_are_atomic() {
    let mut sm = fixture();
    let ctx = sm.tx_context(161);
    let mut other = sm.clone().with_chain_id([0x11; 32]);
    let tx = signed(&sm, 0, create());
    let mut altered = tx.clone();
    if let TxBody::CreateAsset { supply, .. } = &mut altered.tx.body {
        *supply += 1;
    }
    let root = sm.state_root();
    assert_eq!(
        sm.apply_transaction(&altered, ctx),
        Err(CoreError::InvalidSignature)
    );
    assert_eq!(
        other.validate_transaction(&tx, ctx),
        Err(CoreError::InvalidSignature)
    );
    let inactive = signed(&other, 0, create());
    assert!(other.apply_transaction(&inactive, ctx).is_err());
    let mut insufficient_fee = tx.clone();
    insufficient_fee.tx.fee_cap = 9;
    let kp = dev_validator_keypair(5);
    let payload = insufficient_fee.tx.signing_bytes(sm.chain_id());
    insufficient_fee.signature = kp.sign(&payload).0;
    assert!(matches!(
        sm.apply_transaction(&insufficient_fee, ctx),
        Err(CoreError::FeeCapBelowBaseFee { .. })
    ));
    let unknown = signed(&sm, 0, send(1));
    assert!(sm.apply_transaction(&unknown, ctx).is_err());
    assert_eq!(sm.state_root(), root);
    sm.apply_transaction(&tx, ctx).unwrap();
    let root = sm.state_root();
    let mut changed = signed(&sm, 1, send(1));
    changed.tx.body = send(2);
    for bad in [changed, signed(&sm, 1, send(501)), signed(&sm, 1, send(0))] {
        assert!(sm.validate_transaction(&bad, ctx).is_err());
        assert!(sm.apply_transaction(&bad, ctx).is_err());
        assert_eq!(sm.state_root(), root);
    }
}

#[test]
fn restore_rejects_bad_ids_metadata_counts_and_accounting() {
    let mut registry = TokenRegistry::default();
    registry.create(A, example(), 9).unwrap();
    let mut bytes = Vec::new();
    registry.encode(&mut bytes);
    for n in 0..bytes.len() {
        assert!(TokenRegistry::decode(&bytes[..n]).is_err());
    }
    for (offset, value) in [(4, 1), (4, 3), (8 + ADDRESS_LEN, 65), (bytes.len() - 1, 1)] {
        let mut bad = bytes.clone();
        bad[offset] = value;
        assert!(TokenRegistry::decode(&bad).is_err());
    }
    assert!(TokenRegistry::decode(&u32::MAX.to_le_bytes()).is_err());
    registry.0.get_mut(&2).unwrap().ledger.burn(A, 1).unwrap();
    bytes.clear();
    registry.encode(&mut bytes);
    assert!(TokenRegistry::decode(&bytes).is_err());
}
