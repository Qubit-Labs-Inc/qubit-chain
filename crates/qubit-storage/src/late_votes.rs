//! Supplement the tip without modifying the stored block or local signing slots.
use super::*;
use qubit_core::SignedVote;

pub(super) const TABLE: TableDefinition<(u64, u8), &[u8]> = TableDefinition::new("late_precommits");

impl ChainStore {
    /// One verified arrival per height and seat. The engine validates again on restore.
    pub fn record_late_precommit(&self, signed: &SignedVote) -> Result<(), StorageError> {
        let mut bytes = Vec::new();
        signed.encode(&mut bytes);
        let write = self.db.begin_write().map_err(db_err!("begin late vote"))?;
        write
            .open_table(TABLE)
            .map_err(db_err!("open late votes"))?
            .insert(
                (signed.vote.height, signed.vote.validator),
                bytes.as_slice(),
            )
            .map_err(db_err!("store late vote"))?;
        write.commit().map_err(db_err!("commit late vote"))
    }

    pub fn load_late_precommits(&self, height: u64) -> Result<Vec<SignedVote>, StorageError> {
        let read = self.db.begin_read().map_err(db_err!("read late votes"))?;
        let table = read.open_table(TABLE).map_err(db_err!("open late votes"))?;
        let mut votes = Vec::new();
        for entry in table
            .range((height, 0)..=(height, u8::MAX))
            .map_err(db_err!("scan late votes"))?
        {
            let (key, bytes) = entry.map_err(db_err!("read late vote"))?;
            let (signed, len) = SignedVote::decode(bytes.value()).map_err(StorageError::Decode)?;
            if len != bytes.value().len()
                || key.value() != (signed.vote.height, signed.vote.validator)
            {
                return Err(StorageError::InconsistentStore(
                    "malformed late precommit".into(),
                ));
            }
            votes.push(signed);
        }
        Ok(votes)
    }
}
