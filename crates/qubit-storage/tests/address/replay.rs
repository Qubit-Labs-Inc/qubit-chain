//! Differential replay with signed blocks and an independent full-map oracle.
use super::{
    store,
    support::{certify, snapshot},
};
use qubit_core::{
    dev_accounts, dev_keypair, genesis_with_accounts, Address, Block, BlockHeader, CoreError,
    Encode, SignedTransaction, StateMachine, Transaction, ValidatorBitmap, ValidatorSetKeys,
};
use redb::Database;
use std::collections::BTreeSet;

fn genesis(rows: usize) -> (StateMachine, Block) {
    let mut funded = dev_accounts();
    for index in funded.len()..rows {
        let mut key = [0; 32];
        key[..8].copy_from_slice(&(index as u64).to_be_bytes());
        funded.push((Address(key), 1));
    }
    genesis_with_accounts(&ValidatorSetKeys::dev_derived(), &funded)
}

fn chain(rows: usize) -> Vec<Block> {
    let (mut sm, genesis) = genesis(rows);
    let mut chain = vec![genesis];
    let sender = dev_keypair(0);
    let owner = Address::from_public_key(&sender.public.0);
    let mut nonce = 0;
    let recipient = Address([77; 32]);
    for recipients in [
        vec![owner],
        vec![recipient, recipient, owner],
        vec![],
        vec![Address([78; 32]), recipient],
    ] {
        let parent = chain.last().unwrap();
        let height = parent.header.height + 1;
        let mut b = Block {
            header: BlockHeader {
                height,
                protocol_version: sm.protocol_version_at(height),
                prev_hash: parent.hash(),
                state_root: [0; 32],
                proposer: 1,
                timestamp: height,
            },
            transactions: vec![],
            evidence: vec![],
            last_commit_precommits: parent.commit_precommits.clone(),
            commit_participants: ValidatorBitmap::default(),
            commit_precommits: vec![],
        };
        for to in recipients {
            let tx = Transaction::transfer(sender.public.0, to, 1, nonce);
            nonce += 1;
            let signature = sender.sign(&tx.signing_bytes(sm.chain_id())).0;
            b.transactions.push(SignedTransaction { tx, signature });
        }
        b.header.state_root = sm.preview_state_root_after_proposal(&b).unwrap();
        certify(&mut b, sm.chain_id());
        sm.apply_block(&b).unwrap();
        chain.push(b);
    }
    chain
}

fn diff(before: &StateMachine, after: &StateMachine) -> Vec<Address> {
    before
        .accounts()
        .keys()
        .chain(after.accounts().keys())
        .filter(|k| before.account(k) != after.account(k))
        .copied()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[test]
fn signed_changes_survive_abort_retry_and_reopen() {
    compare(8);
}

#[test]
#[ignore = "large disposable databases, run separately in release mode"]
fn million_account_signed_replay() {
    compare(1_000_000);
}

fn compare(rows: usize) {
    use qubit_storage::ChainStore;
    use std::time::Instant;
    let blocks = chain(rows);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("signed.redb");
    let open = || {
        store::Trial::replay(
            Database::create(&path).unwrap(),
            blocks.iter().map(Block::hash).collect(),
        )
    };
    let (mut sm, genesis) = genesis(rows);
    assert_eq!(sm.accounts().len(), rows);
    let control_path = dir.path().join("control.redb");
    let control = || ChainStore::open(&control_path).unwrap();
    control()
        .commit_genesis(
            &genesis,
            &snapshot(&sm, &genesis),
            &ValidatorSetKeys::dev_derived(),
        )
        .unwrap();
    let mut db = open();
    db.replace(&snapshot(&sm, &genesis));
    for (index, pair) in blocks.windows(2).enumerate() {
        let parent = &pair[0];
        let block = &pair[1];
        let mut candidate = sm.clone();
        let t = Instant::now();
        let keys = candidate.apply_block_tracked(block).unwrap();
        let apply = t.elapsed();
        assert_eq!(keys, diff(&sm, &candidate));
        assert_eq!(keys.len(), [1, 2, 0, 3][index]);
        let t = Instant::now();
        let mut next = snapshot(&candidate, block);
        let export = t.elapsed();
        let mut expected = vec![];
        next.encode(&mut expected);
        if index == 1 {
            assert!(matches!(
                db.delta(&mut next, &keys, parent.hash(), |tx| {
                    tx.abort().unwrap();
                    Err("abort")
                }),
                Err("abort")
            ));
            drop(db);
            db = open();
            db.validate(&snapshot(&sm, parent));
        }
        // Keep the candidate and its key list until the durable write succeeds.
        let baseline = control();
        let t = Instant::now();
        baseline.commit_block(block, &next).unwrap();
        let commit = t.elapsed();
        drop(baseline);
        let stats = db
            .delta(&mut next, &keys, parent.hash(), store::commit)
            .unwrap()
            .unwrap();
        eprintln!("rows={rows} height={} changed={} apply={apply:?} export={export:?} chainstore={commit:?} delta_ns={}", block.header.height,keys.len(),stats.total+stats.encode);
        let saved = control().load_snapshot().unwrap().unwrap();
        let mut actual = vec![];
        saved.encode(&mut actual);
        assert!(
            expected == actual,
            "ChainStore differs from canonical export"
        );
        drop((expected, actual));
        sm = candidate;
        drop(db);
        db = open();
        db.validate(&saved);
        assert_eq!(sm.state_root(), block.header.state_root);
        assert!(db
            .delta(&mut next, &keys, parent.hash(), store::commit)
            .unwrap()
            .is_none());
    }
}

#[test]
fn failed_execution_does_not_publish_or_leak_changes() {
    let blocks = chain(8);
    let (mut sm, _) = genesis(8);
    let before = sm.export_snapshot();
    for wrong_root in [true, false] {
        let mut bad = blocks[1].clone();
        if wrong_root {
            bad.header.state_root = [99; 32]
        } else {
            bad.transactions.push(bad.transactions[0].clone());
        }
        certify(&mut bad, sm.chain_id());
        let err = sm.apply_block_tracked(&bad).unwrap_err();
        if wrong_root {
            assert!(matches!(err, CoreError::InvalidStateRoot { .. }));
        } else {
            assert_eq!(
                err,
                CoreError::InvalidNonce {
                    expected: 1,
                    got: 0
                }
            );
        }
        assert_eq!(sm.export_snapshot(), before);
    }
    assert_eq!(sm.apply_block_tracked(&blocks[1]).unwrap().len(), 1);
}
