//! Exclusive block execution. The native account map moves, never aliases.
//! All other fields still use the ordinary StateMachine clone.
use super::{
    Accounts, Block, CoreError, EquivocationEvidence, SignedTransaction, StateMachine,
    ValidatorBitmap, MAX_EVIDENCE_PER_BLOCK,
};
use std::mem;

struct Stage<'a> {
    live: &'a mut StateMachine,
    // Protect the moved map even if cloning the other fields unwinds.
    detached: Option<Accounts>,
    candidate: Option<StateMachine>,
}

impl<'a> Stage<'a> {
    fn new(live: &'a mut StateMachine) -> Self {
        let detached = Some(mem::take(&mut live.accounts));
        let mut stage = Self {
            live,
            detached,
            candidate: None,
        };
        let mut candidate = stage.live.clone();
        candidate.accounts = stage.detached.take().unwrap();
        stage.candidate = Some(candidate);
        stage.state().accounts.begin();
        stage
    }

    fn state(&mut self) -> &mut StateMachine {
        self.candidate.as_mut().unwrap()
    }

    fn commit(mut self, tracked: bool) -> Vec<super::Address> {
        let keys = self.state().accounts.finish(tracked);
        *self.live = self.candidate.take().unwrap();
        keys
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if let Some(mut candidate) = self.candidate.take() {
            candidate.accounts.rollback();
            self.live.accounts = candidate.accounts;
        } else if let Some(accounts) = self.detached.take() {
            self.live.accounts = accounts;
        }
    }
}

impl StateMachine {
    pub(super) fn execute(
        &mut self,
        block: &Block,
        tracked: bool,
    ) -> Result<Vec<super::Address>, CoreError> {
        let mut stage = Stage::new(self);
        stage.state().apply_block_contents(block, true)?;
        let got = stage.state().state_root();
        if block.header.state_root != got {
            return Err(CoreError::InvalidStateRoot {
                expected: block.header.state_root,
                got,
            });
        }
        Ok(stage.commit(tracked))
    }

    /// Exclusive preview for proposal builders and validators. Always rolls back.
    pub fn preview_proposal(&mut self, block: &Block) -> Result<[u8; 32], CoreError> {
        Stage::new(self).state().preview_contents(block)
    }

    pub(super) fn preview_contents(&mut self, block: &Block) -> Result<[u8; 32], CoreError> {
        let mut preview = block.clone();
        preview.commit_participants = ValidatorBitmap::default();
        preview.commit_precommits.clear();
        self.apply_block_contents(&preview, false)?;
        Ok(self.state_root())
    }

    /// Simulate in proposal order so conflicting nonces cannot both get in.
    /// Selection uses the existing no-proposer context. Final preview runs
    /// independently with proposer tips and all block-level transitions.
    pub fn select_proposal_contents(
        &mut self,
        height: u64,
        pending: &[EquivocationEvidence],
        pool: &[SignedTransaction],
    ) -> (Vec<EquivocationEvidence>, Vec<SignedTransaction>) {
        if pending.is_empty() && pool.is_empty() {
            return (vec![], vec![]);
        }
        let ctx = self.tx_context(height);
        let mut stage = Stage::new(self);
        let scratch = stage.state();
        let evidence = pending
            .iter()
            .filter(|e| scratch.apply_evidence_at(e, height).is_ok())
            .take(MAX_EVIDENCE_PER_BLOCK)
            .cloned()
            .collect();
        let mut txs = Vec::new();
        for tx in pool {
            if txs.len() >= crate::block::MAX_TRANSACTIONS_PER_BLOCK {
                break;
            }
            if scratch.apply_transaction(tx, ctx).is_ok() {
                txs.push(tx.clone())
            }
        }
        (evidence, txs)
    }

    /// Test an individual pending proof without applying its penalty.
    pub fn preview_evidence(
        &mut self,
        e: &EquivocationEvidence,
        height: u64,
    ) -> Result<(), CoreError> {
        Stage::new(self).state().apply_evidence_at(e, height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dev_genesis, Account, Address};
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn unwinding_restores_first_values_absent_rows_and_metadata() {
        let (mut sm, _) = dev_genesis();
        let before = sm.export_snapshot();
        let key = before.accounts[0].0;
        let absent = Address([91; 32]);
        assert!(sm.account(&absent).is_none());
        let failed = catch_unwind(AssertUnwindSafe(|| {
            let mut stage = Stage::new(&mut sm);
            let state = stage.state();
            state.insert_account(key, Account::new(100));
            state.insert_account(key, Account::new(99));
            state.insert_account(absent, Account::new(200));
            state.base_fee = 123;
            panic!("injected unwind");
        }));
        assert!(failed.is_err());
        assert_eq!(sm.export_snapshot(), before);
        drop(Stage::new(&mut sm));
        assert_eq!(sm.export_snapshot(), before);
    }

    #[test]
    fn insertion_order_does_not_affect_roots_or_account_bytes() {
        use crate::Encode;
        let (mut left, _) = dev_genesis();
        let mut right = left.clone();
        let mut rows = Vec::new();
        for i in 0..1024u64 {
            let key = Address(qubit_crypto::hash256(&i.to_le_bytes()));
            rows.push((
                key,
                Account {
                    balance: u128::MAX - i as u128,
                    nonce: i,
                },
            ));
        }
        for (key, row) in &rows {
            left.insert_account(*key, row.clone());
        }
        for (key, row) in rows.into_iter().rev() {
            right.insert_account(key, row);
        }
        assert_eq!(left.state_root(), right.state_root());
        let a = left.export_snapshot();
        let mut b = right.export_snapshot();
        b.accounts.sort_by_key(|(id, _)| id.0);
        let mut expected = vec![];
        b.encode(&mut expected);
        let mut actual = vec![];
        a.encode(&mut actual);
        assert!(actual == expected);
    }
}
