use qubit_core::{
    Address, Block, BlockHeader, SignedTransaction, StateMachine, Transaction, ValidatorBitmap,
};

pub fn proposal(
    state: &StateMachine,
    parent: &Block,
    sender: &qubit_crypto::DsaKeypair,
    recipient: Address,
    transfers: u64,
) -> Block {
    let index = parent.header.height;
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
    block
}
