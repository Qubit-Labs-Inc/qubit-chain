//! Rehearsal snapshots must never replace a finalized chain snapshot.
use super::{ChainStore, StorageError, ValidatorSetKeys, META_TABLE};
use qubit_core::{state::rotations::RotationPlan, StateMachine};
use redb::ReadableDatabase;

const KEY: &str = "rotation_rehearsal_v1";

impl ChainStore {
    /// Save the state and signer history in a single durable record.
    pub fn save_rotation_rehearsal(
        &self,
        state: &StateMachine,
        plan: &RotationPlan,
    ) -> Result<(), StorageError> {
        let bytes = plan.snapshot(state).map_err(StorageError::Decode)?;
        let mut write = self
            .db
            .begin_write()
            .map_err(db_err!("begin rotation snapshot"))?;
        write.set_two_phase_commit(true);
        {
            let mut meta = write.open_table(META_TABLE).map_err(db_err!("open meta"))?;
            meta.insert(KEY, bytes.as_slice())
                .map_err(db_err!("write rotation snapshot"))?;
        }
        write.commit().map_err(db_err!("commit rotation snapshot"))
    }

    /// The caller supplies the expected commitment from outside this record.
    pub fn load_rotation_rehearsal(
        &self,
        validators: ValidatorSetKeys,
        expected: [u8; 32],
    ) -> Result<Option<(StateMachine, RotationPlan)>, StorageError> {
        let read = self
            .db
            .begin_read()
            .map_err(db_err!("read rotation snapshot"))?;
        let meta = read.open_table(META_TABLE).map_err(db_err!("open meta"))?;
        let bytes = meta.get(KEY).map_err(db_err!("get rotation snapshot"))?;
        bytes
            .map(|b| {
                RotationPlan::restore(validators, b.value(), expected).map_err(StorageError::Decode)
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubit_core::{
        dev_genesis,
        fees::FeeParams,
        protocol::ProtocolSchedule,
        rotation::{Role, RotationContext, RotationProof},
        validator_keys::dev_validator_keypair,
        SignedTransaction, StakingParams, Transaction, TxBody,
    };

    #[test]
    fn pending_rotation_survives_reopening_without_replacing_live_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rotation.redb");
        let (sm, _) = dev_genesis();
        let mut state = sm
            .with_protocol_schedule(ProtocolSchedule::new(vec![(0, 1), (1, 2)]).unwrap())
            .with_staking_params(StakingParams {
                fee: FeeParams::FREE,
                ..StakingParams::MAINLINE
            });
        state.settle_genesis();
        let owner = dev_validator_keypair(0);
        let next = dev_validator_keypair(10);
        let first = 1 + state.staking_params().epoch_blocks;
        let ctx = RotationContext {
            chain_id: *state.chain_id(),
            authority: owner.public.clone(),
            current: owner.public.clone(),
            generation: 0,
            effective_height: first,
        };
        let proof = RotationProof {
            incoming: next.public.clone(),
            authorization: owner.sign(&ctx.signing_bytes(&next.public, Role::Authority)),
            possession: next.sign(&ctx.signing_bytes(&next.public, Role::Incoming)),
        };
        let tx = Transaction {
            sender: owner.public.0,
            nonce: 0,
            fee_cap: 0,
            tip: 0,
            body: TxBody::RotateSigner {
                first,
                proof: Box::new(proof),
            },
        };
        let signed = SignedTransaction {
            signature: owner.sign(&tx.signing_bytes(state.chain_id())).0,
            tx,
        };
        let mut plan = RotationPlan::default();
        let old = plan.state_root(&state).unwrap();
        plan.schedule(&state, 1, &signed).unwrap();
        let expected = plan.state_root(&state).unwrap();
        let keys = state.validator_set().clone();
        {
            let store = ChainStore::open(&path).unwrap();
            store.save_rotation_rehearsal(&state, &plan).unwrap();
        }
        let store = ChainStore::open(&path).unwrap();
        assert!(store.load_snapshot().unwrap().is_none());
        assert!(store.load_rotation_rehearsal(keys.clone(), old).is_err());
        let (saved, history) = store
            .load_rotation_rehearsal(keys, expected)
            .unwrap()
            .unwrap();
        assert_eq!(history, plan);
        assert_eq!(saved.state_root(), state.state_root());
    }
}
