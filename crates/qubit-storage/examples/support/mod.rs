//! Signed development fixtures shared by the baseline and replay checks.
use qubit_core::{
    validator_keypair, vote_signing_bytes, Block, ChainSnapshot, SignedVote, StateMachine,
    ValidatorBitmap, ValidatorId, Vote, VoteType, VALIDATOR_COUNT,
};
pub fn snapshot(state: &StateMachine, block: &Block) -> ChainSnapshot {
    ChainSnapshot::new(
        block.header.height,
        block.hash(),
        state.export_snapshot(),
        vec![],
        vec![],
    )
}

pub fn certify(block: &mut Block, chain: &[u8; 32]) {
    block.commit_precommits.clear();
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
