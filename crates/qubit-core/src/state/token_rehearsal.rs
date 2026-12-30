//! Build the last certified parent and two child blocks for offline node tests.
//! The parent compresses earlier epochs using real votes and both readiness
//! checks. The children go through normal block execution and peer validation.
use super::*;
use crate::consensus_vote::{SignedVote, Vote};
use crate::{dev_validator_keypair, BlockHeader, FeeParams, Transaction};

fn sign(sm: &StateMachine, id: u8, body: TxBody) -> SignedTransaction {
    let key = dev_validator_keypair(id);
    let sender = key.public.0;
    let owner = Address::from_public_key(&sender);
    let tx = Transaction {
        sender,
        nonce: sm.account(&owner).map_or(0, |a| a.nonce),
        body,
        fee_cap: sm.base_fee(),
        tip: 0,
    };
    let signature = key.sign(&tx.signing_bytes(sm.chain_id())).0;
    SignedTransaction { tx, signature }
}

fn parent_state() -> StateMachine {
    let (state, _) = crate::dev_genesis();
    let mut sm = state
        .with_chain_id([0xad; 32])
        .with_protocol_schedule(ProtocolSchedule::new(vec![(0, 2)]).unwrap())
        .with_staking_params(StakingParams {
            epoch_blocks: 10,
            fee: FeeParams::FREE,
            ..StakingParams::MAINLINE
        });
    sm.settle_genesis();
    let releases = [
        upgrades::v4_release(),
        upgrades::v5_release(),
        upgrades::v6_release(),
        upgrades::v7_release(),
        upgrades::v8_release(),
        upgrades::v9_release(),
        upgrades::v10_release(),
    ];
    for (index, release) in releases.into_iter().enumerate() {
        let height = 21 + 20 * index as u64;
        sm.migrate_for_block(height).unwrap();
        let current = sm.protocol_version_at(height);
        if current == upgrades::V5 {
            sm.metadata.record_time(1_800_000_000_000).unwrap();
        }
        let proposal = TxBody::ProposeUpgrade {
            version: current + 1,
            release,
            first: height + 20,
        };
        let tx = sign(&sm, 0, proposal);
        sm.apply_transaction(&tx, sm.tx_context(height + 1))
            .unwrap();
        let proposal = tx.hash();
        for id in 0..3 {
            let vote = sign(&sm, id, TxBody::UpgradeReady { proposal });
            sm.apply_transaction(&vote, sm.tx_context(height + 2))
                .unwrap();
        }
        sm.settle_staking(height + 9, current).unwrap();
        sm.settle_staking(height + 19, current).unwrap();
    }
    sm.validate_upgrade_history(160).unwrap();
    sm
}

fn certify(sm: &StateMachine, block: &mut Block) {
    let view = sm.view_at(block.header.height);
    block.commit_participants = ValidatorBitmap::empty(view.len());
    for id in 0..4 {
        let key = dev_validator_keypair(id);
        let validator = view.position_of(&key.public.0).unwrap();
        let vote = Vote {
            vote_type: VoteType::Precommit,
            height: block.header.height,
            round: 0,
            block_hash: block.proposal_hash(),
            validator,
        };
        let sig = key.sign(&crate::vote_signing_bytes(sm.chain_id(), &vote));
        block.commit_precommits.push(SignedVote {
            vote,
            signature: sig.0,
        });
        block.commit_participants.set(validator as usize);
    }
}

fn child(sm: &mut StateMachine, parent: &Block, body: TxBody) -> Block {
    let mut block = Block {
        header: BlockHeader {
            protocol_version: upgrades::V10,
            height: parent.header.height + 1,
            prev_hash: parent.hash(),
            state_root: [0; 32],
            proposer: 0,
            timestamp: sm.last_timestamp_ms() + 1,
        },
        transactions: vec![sign(sm, 0, body)],
        evidence: vec![],
        last_commit_precommits: parent.commit_precommits.clone(),
        commit_participants: ValidatorBitmap::default(),
        commit_precommits: vec![],
    };
    block.header.state_root = sm.preview_state_root_after_proposal(&block).unwrap();
    certify(sm, &mut block);
    sm.apply_block(&block).unwrap();
    block
}

pub const RECIPIENT: Address = Address([7; 32]);

pub fn history() -> (StateMachine, Block, Block, Block) {
    let state = parent_state();
    let mut parent = Block {
        header: BlockHeader {
            protocol_version: upgrades::V9,
            height: 160,
            prev_hash: [3; 32],
            state_root: state.state_root(),
            proposer: 0,
            timestamp: state.last_timestamp_ms(),
        },
        transactions: vec![],
        evidence: vec![],
        last_commit_precommits: vec![],
        commit_participants: ValidatorBitmap::default(),
        commit_precommits: vec![],
    };
    certify(&state, &mut parent);
    let mut sm = state.clone();
    let issue = TxBody::CreateAsset {
        metadata: TokenMetadata::example(),
        supply: 500,
    };
    let created = child(&mut sm, &parent, issue);
    let transfer = TxBody::AssetTransfer {
        asset_id: 2,
        recipient: RECIPIENT,
        value: 75,
    };
    let paid = child(&mut sm, &created, transfer);
    (state, parent, created, paid)
}
