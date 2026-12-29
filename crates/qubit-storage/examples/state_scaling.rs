//! Offline native-account baseline. See docs/STATE_SCALING.md.
use qubit_core::{
    dev_accounts, dev_keypair, genesis_with_accounts, validator_keypair, vote_signing_bytes,
    Address, Block, BlockHeader, ChainSnapshot, Encode, SignedTransaction, SignedVote,
    StateMachine, Transaction, ValidatorBitmap, ValidatorId, ValidatorSetKeys, Vote, VoteType,
    VALIDATOR_COUNT,
};
use qubit_storage::ChainStore;
use std::hint::black_box;
use std::time::Instant;

fn timed<T>(work: impl FnOnce() -> T) -> (T, u128) {
    let start = Instant::now();
    let value = black_box(work());
    (value, start.elapsed().as_nanos())
}

fn snapshot(state: &StateMachine, block: &Block) -> ChainSnapshot {
    ChainSnapshot::new(
        block.header.height,
        block.hash(),
        state.export_snapshot(),
        vec![],
        vec![],
    )
}

fn certify(block: &mut Block, chain: &[u8; 32]) {
    let block_hash = block.proposal_hash();
    block.commit_participants = ValidatorBitmap::empty(VALIDATOR_COUNT);
    for i in 0..VALIDATOR_COUNT {
        let validator = i as ValidatorId;
        let vote = Vote {
            vote_type: VoteType::Precommit,
            height: block.header.height,
            round: 0,
            block_hash,
            validator,
        };
        let key = validator_keypair(validator);
        let signature = key.sign(&vote_signing_bytes(chain, &vote)).0;
        block.commit_precommits.push(SignedVote { vote, signature });
        block.commit_participants.set(i);
    }
}

fn run(rows: usize, transfers: u64, samples: u64) {
    let keys = ValidatorSetKeys::dev_derived();
    let mut accounts = dev_accounts();
    let recipient = accounts[1].0;
    for i in accounts.len()..rows {
        let mut address = [0; 32];
        address[..8].copy_from_slice(&(i as u64).to_be_bytes());
        accounts.push((Address(address), 1));
    }
    let (mut state, mut parent) = genesis_with_accounts(&keys, &accounts);
    drop(accounts);
    assert_eq!(state.accounts().len(), rows);
    let sender = dev_keypair(0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chain.redb");
    let store = ChainStore::open(&path).unwrap();
    store
        .commit_genesis(&parent, &snapshot(&state, &parent), &keys)
        .unwrap();

    // Discard two full warmup blocks. Signing and diagnostic probes are
    // outside the stage timers. Each sample extends the same durable chain.
    for index in 0..samples + 2 {
        let height = index + 1;
        let mut block = Block {
            header: BlockHeader {
                protocol_version: state.protocol_version_at(height),
                height,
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
        for offset in 0..transfers {
            let nonce = index * transfers + offset;
            let tx = Transaction::transfer(sender.public.0, recipient, 1, nonce);
            let signature = sender.sign(&tx.signing_bytes(state.chain_id())).0;
            block.transactions.push(SignedTransaction { tx, signature });
        }
        let (root, preview) = timed(|| state.preview_state_root_after_proposal(&block).unwrap());
        block.header.state_root = root;
        certify(&mut block, state.chain_id());
        let (_, apply) = timed(|| state.apply_block(&block).unwrap());
        let (snap, export) = timed(|| snapshot(&state, &block));
        let (_, commit) = timed(|| store.commit_block(&block, &snap).unwrap());

        let (copy, clone) = timed(|| state.clone());
        drop(copy);
        let (check, hash) = timed(|| state.state_root());
        assert_eq!(check, root);
        let mut bytes = Vec::new();
        let (_, encode) = timed(|| snap.encode(&mut bytes));
        let size = bytes.len();
        assert_eq!(state.accounts().len(), rows);
        if index >= 2 {
            println!(
                "{rows},{transfers},{height},{size},{preview},{apply},{export},{commit},{clone},{hash},{encode}"
            );
        }
        parent = block;
    }
    drop(store);
    let (restored, reopen) = timed(|| {
        let db = ChainStore::open(&path).unwrap();
        let saved = db.load_snapshot().unwrap().unwrap();
        assert_eq!(saved.finalized_height, parent.header.height);
        assert_eq!(saved.last_finalized_hash, parent.hash());
        StateMachine::from_snapshot(keys, saved.state).unwrap()
    });
    assert_eq!(restored.state_root(), parent.header.state_root);
    eprintln!("verified rows={rows} transfers={transfers} reopen_ns={reopen}");
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let samples = args.first().map_or(10, |s| s.parse::<u64>().unwrap());
    assert!((1..=10000).contains(&samples));
    let sizes = if args.len() > 1 {
        args[1..].iter().map(|s| s.parse().unwrap()).collect()
    } else {
        vec![1000, 10000, 100000]
    };
    println!("rows,tx,height,snapshot_bytes,preview_ns,apply_ns,export_ns,commit_ns,clone_ns,root_ns,encode_ns");
    for rows in sizes {
        assert!((8..=1_000_000).contains(&rows));
        for transfers in [0, 1] {
            run(rows, transfers, samples);
        }
    }
}
