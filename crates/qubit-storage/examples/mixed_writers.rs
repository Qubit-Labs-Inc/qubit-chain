//! One step of the disposable Linux rehearsal in scripts/mixed-writers.sh.
//! Compile the same driver against the base and candidate storage crates.
#[path = "support/proposal.rs"]
mod proposal;
mod support;
use qubit_core::{
    dev_accounts, dev_genesis, dev_keypair, ProposalRecord, StateMachine, ValidatorSetKeys,
    VoteRecord, VoteSlot, VoteType,
};
use qubit_storage::ChainStore;

fn main() {
    let height = std::env::args().nth(1).unwrap().parse::<u64>().unwrap();
    assert!((1..=6).contains(&height));
    assert_eq!(
        cfg!(feature = "shadow-accounts"),
        matches!(height, 2 | 3 | 5 | 6)
    );
    if height == 1 {
        std::fs::create_dir("mixed-dev-chain").unwrap();
    }
    let path = "mixed-dev-chain/test.redb";
    let db = ChainStore::open(path).unwrap();
    let (initial, genesis) = dev_genesis();
    let keys = ValidatorSetKeys::dev_derived();
    let vote = VoteRecord {
        slot: VoteSlot {
            height: 10,
            round: 1,
            vote_type: VoteType::Precommit,
        },
        block_hash: [9; 32],
    };
    let proposal = ProposalRecord {
        height: 10,
        round: 1,
        block_hash: [8; 32],
    };
    if height == 1 {
        db.commit_genesis(&genesis, &support::snapshot(&initial, &genesis), &keys)
            .unwrap();
        db.record_vote(&vote).unwrap();
        db.record_proposal(&proposal).unwrap();
    }
    let check_journal = |store: &ChainStore| {
        assert_eq!(store.load_vote_records(0).unwrap(), vec![vote]);
        assert_eq!(store.load_proposal_records(0).unwrap(), vec![proposal]);
    };
    check_journal(&db);
    let saved = db.load_snapshot().unwrap().unwrap();
    assert_eq!(saved.state.chain_id, *initial.chain_id());
    assert_eq!(saved.finalized_height, height - 1);
    let parent = db.load_block(height - 1).unwrap().unwrap();
    assert_eq!(saved.last_finalized_hash, parent.hash());
    let mut state = StateMachine::from_snapshot(keys, saved.state).unwrap();
    assert_eq!(state.state_root(), parent.header.state_root);
    #[cfg(feature = "shadow-accounts")]
    match height {
        // First enable, then re-enable after the base writer advanced.
        2 | 5 => assert!(matches!(
            db.verify_shadow_snapshot(),
            Err(qubit_storage::StorageError::InconsistentStore(_))
        )),
        _ => db.verify_shadow_snapshot().unwrap(),
    }
    let mut block = proposal::proposal(&state, &parent, &dev_keypair(0), dev_accounts()[1].0, 1);
    block.header.state_root = state.preview_proposal(&block).unwrap();
    support::certify(&mut block, state.chain_id());
    #[cfg(feature = "shadow-accounts")]
    let changes = state.apply_block_tracked(&block).unwrap();
    #[cfg(not(feature = "shadow-accounts"))]
    state.apply_block(&block).unwrap();
    let next = support::snapshot(&state, &block);
    #[cfg(feature = "shadow-accounts")]
    db.commit_tracked(&block, &next, &changes).unwrap();
    #[cfg(not(feature = "shadow-accounts"))]
    db.commit_block(&block, &next).unwrap();
    drop(db);
    let db = ChainStore::open(path).unwrap();
    check_journal(&db);
    assert_eq!(db.load_snapshot().unwrap(), Some(next));
    assert_eq!(db.load_block(height).unwrap().unwrap().hash(), block.hash());
    #[cfg(feature = "shadow-accounts")]
    db.verify_shadow_snapshot().unwrap();
    println!(
        "height {height} shadow={} verified",
        cfg!(feature = "shadow-accounts")
    );
}
