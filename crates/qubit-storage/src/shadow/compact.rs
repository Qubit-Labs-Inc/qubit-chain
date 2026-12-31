//! Experimental comparison only. Never substitute a shadow result at startup.
use super::{mismatch, Account, Address, ChainSnapshot, StorageError, HEAD, META_TABLE, ROWS};
use crate::{read_stored, ChainStore, BLOCKS_TABLE, SNAPSHOT_KEY};
use redb::{ReadableDatabase, ReadableTable};

pub(super) const KEY: &str = "shadow_snapshot";
const VERSION: &[u8; 4] = b"QSM\x01";
const PREFIX: usize = VERSION.len() + 32 + 8;

pub(super) fn encode(snapshot: &ChainSnapshot, root: &[u8; 32]) -> Vec<u8> {
    let mut bytes = VERSION.to_vec();
    bytes.extend_from_slice(root);
    bytes.extend_from_slice(&(snapshot.state.accounts.len() as u64).to_le_bytes());
    // The embedded codec already carries chain ID, height, block hash and schema.
    snapshot.encode_without_accounts(&mut bytes);
    bytes
}

impl ChainStore {
    /// Compare both persisted formats in a single read view. Only the
    /// diagnostic can see the reconstructed snapshot. No fallback or repair.
    pub fn verify_shadow_snapshot(&self) -> Result<(), StorageError> {
        let read = self
            .db
            .begin_read()
            .map_err(db_err!("begin shadow verification"))?;
        let meta = read
            .open_table(META_TABLE)
            .map_err(db_err!("open metadata"))?;
        let get = |key| {
            meta.get(key)
                .map_err(db_err!("read metadata"))?
                .ok_or_else(mismatch)
        };
        let expected =
            ChainSnapshot::decode(get(SNAPSHOT_KEY)?.value()).map_err(StorageError::Decode)?;
        let blocks = read
            .open_table(BLOCKS_TABLE)
            .map_err(db_err!("open blocks"))?;
        let height = blocks
            .last()
            .map_err(db_err!("read tip"))?
            .ok_or_else(mismatch)?
            .0
            .value();
        let block = read_stored(&blocks, height)?.ok_or_else(mismatch)?;
        let record = get(KEY)?;
        // Compare the entire encoding before decoding variable-length data.
        // This also rejects unknown versions, trailing bytes and stale heads.
        if height != expected.finalized_height
            || block.header.height != height
            || block.hash() != expected.last_finalized_hash
            || get(HEAD)?.value() != expected.last_finalized_hash
            || record.value() != encode(&expected, &block.header.state_root)
        {
            return Err(mismatch());
        }
        let mut rebuilt =
            ChainSnapshot::decode(&record.value()[PREFIX..]).map_err(StorageError::Decode)?;
        if !rebuilt.state.accounts.is_empty() {
            return Err(mismatch());
        }
        let rows = read.open_table(ROWS).map_err(db_err!("open shadow rows"))?;
        let count = expected.state.accounts.len();
        rebuilt.state.accounts.reserve_exact(count);
        for entry in rows.iter().map_err(db_err!("scan shadow rows"))? {
            let (key, value) = entry.map_err(db_err!("read shadow row"))?;
            let bytes: &[u8; 24] = value.value().try_into().map_err(|_| mismatch())?;
            if rebuilt.state.accounts.len() == count {
                return Err(mismatch());
            }
            let address = Address(key.value().try_into().map_err(|_| mismatch())?);
            let balance = u128::from_le_bytes(bytes[..16].try_into().unwrap());
            let nonce = u64::from_le_bytes(bytes[16..].try_into().unwrap());
            rebuilt
                .state
                .accounts
                .push((address, Account { balance, nonce }));
        }
        if rebuilt != expected {
            return Err(mismatch());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubit_core::{dev_genesis, Encode, ValidatorSetKeys};

    #[test]
    fn malformed_or_mismatched_companions_never_replace_the_full_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let store = ChainStore::open(dir.path().join("test.redb")).unwrap();
        let (state, block) = dev_genesis();
        let mut snapshot =
            ChainSnapshot::new(0, block.hash(), state.export_snapshot(), vec![], vec![]);
        let bytes = encode(&snapshot, &block.header.state_root);
        let accounts = std::mem::take(&mut snapshot.state.accounts);
        let mut canonical = Vec::new();
        snapshot.encode(&mut canonical);
        assert_eq!(&bytes[PREFIX..], canonical);
        snapshot.state.accounts = accounts;
        store
            .commit_genesis(&block, &snapshot, &ValidatorSetKeys::dev_derived())
            .unwrap();
        store.verify_shadow_snapshot().unwrap();
        let replace = |value: &[u8]| {
            let tx = store.db.begin_write().unwrap();
            tx.open_table(META_TABLE)
                .unwrap()
                .insert(KEY, value)
                .unwrap();
            tx.commit().unwrap();
        };
        let reject = |bad: &[u8]| {
            replace(bad);
            assert!(matches!(
                store.verify_shadow_snapshot(),
                Err(StorageError::InconsistentStore(_))
            ));
            assert_eq!(store.load_snapshot().unwrap().as_ref(), Some(&snapshot));
        };
        // Envelope version, root, count, snapshot schema, height, hash and chain ID.
        for index in [3, 4, 36, PREFIX, PREFIX + 4, PREFIX + 12, PREFIX + 44] {
            let mut bad = bytes.clone();
            bad[index] ^= 1;
            reject(&bad);
        }
        reject(&bytes[..PREFIX - 1]);
        let mut trailing = bytes.clone();
        trailing.push(0);
        reject(&trailing);
        replace(&bytes);
        store.verify_shadow_snapshot().unwrap();
        for value in [&[0u8; 23][..], &[0u8; 24][..]] {
            let tx = store.db.begin_write().unwrap();
            tx.open_table(ROWS)
                .unwrap()
                .insert(snapshot.state.accounts[0].0.as_bytes().as_slice(), value)
                .unwrap();
            tx.commit().unwrap();
            assert!(store.verify_shadow_snapshot().is_err());
            assert_eq!(store.load_snapshot().unwrap().as_ref(), Some(&snapshot));
        }
    }
}
