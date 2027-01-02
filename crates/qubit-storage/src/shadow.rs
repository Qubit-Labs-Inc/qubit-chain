//! Optional differential writer inside the real ChainStore transaction.
//! No reader, restart or sync path trusts this table.
use super::{ChainSnapshot, StorageError, META_TABLE};
use qubit_core::{Account, Address};
use redb::{ReadableTable, TableDefinition, WriteTransaction};

mod compact;

const ROWS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("shadow_accounts_v1");
const HEAD: &str = "shadow_accounts_head_v1";

fn value(account: &Account) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..16].copy_from_slice(&account.balance.to_le_bytes());
    bytes[16..].copy_from_slice(&account.nonce.to_le_bytes());
    bytes
}

fn mismatch() -> StorageError {
    StorageError::InconsistentStore("shadow accounts disagree with canonical snapshot".into())
}

fn audit(
    table: &impl ReadableTable<&'static [u8], &'static [u8]>,
    expected: &[(Address, Account)],
) -> Result<(), StorageError> {
    let mut actual = table.iter().map_err(db_err!("scan shadow accounts"))?;
    for (key, account) in expected {
        let (k, v) = actual
            .next()
            .ok_or_else(mismatch)?
            .map_err(db_err!("read shadow row"))?;
        if k.value() != key.as_bytes() || v.value() != value(account) {
            return Err(mismatch());
        }
    }
    if actual.next().is_some() {
        return Err(mismatch());
    }
    Ok(())
}

fn lookup<'a>(snapshot: &'a ChainSnapshot, key: &Address) -> Option<&'a Account> {
    let rows = &snapshot.state.accounts;
    rows.binary_search_by_key(key, |r| r.0)
        .ok()
        .map(|i| &rows[i].1)
}

pub(super) fn update(
    tx: &WriteTransaction,
    root: &[u8; 32],
    old: Option<&ChainSnapshot>,
    next: &ChainSnapshot,
    changes: Option<&[Address]>,
) -> Result<(), StorageError> {
    let mut meta = tx
        .open_table(META_TABLE)
        .map_err(db_err!("open shadow metadata"))?;
    // Genesis, checkpoint replacement, first enable and intervening writes
    // by a normal binary all need a fresh baseline.
    let marker = meta.get(HEAD).map_err(db_err!("read shadow marker"))?;
    let prev = old.filter(|s| {
        marker
            .as_ref()
            .is_some_and(|m| m.value() == s.last_finalized_hash)
    });
    drop(marker);
    if prev.is_none() {
        tx.delete_table(ROWS)
            .map_err(db_err!("reset shadow accounts"))?;
    }
    let mut table = tx
        .open_table(ROWS)
        .map_err(db_err!("open shadow accounts"))?;
    // A missing or stale baseline requires a rebuild even with a journal.
    if let (Some(before), Some(keys)) = (prev, changes) {
        if !keys.windows(2).all(|w| w[0] < w[1]) {
            return Err(mismatch());
        }
        for key in keys {
            let old = lookup(before, key);
            let new = lookup(next, key);
            if old == new {
                return Err(mismatch());
            }
            let k = key.as_bytes().as_slice();
            match new {
                Some(account) => {
                    table
                        .insert(k, value(account).as_slice())
                        .map_err(db_err!("write tracked row"))?;
                }
                None => {
                    table.remove(k).map_err(db_err!("remove tracked row"))?;
                }
            }
            #[cfg(all(test, target_os = "linux"))]
            recovery::after_row();
        }
    } else {
        let mut prior = prev
            .map_or(&[][..], |s| s.state.accounts.as_slice())
            .iter()
            .peekable();
        // Independent sorted diff gives a reference for the execution journal.
        for (key, account) in &next.state.accounts {
            while prior.peek().is_some_and(|r| r.0 < *key) {
                let (gone, _) = prior.next().unwrap();
                table
                    .remove(gone.as_bytes().as_slice())
                    .map_err(db_err!("remove shadow account"))?;
            }
            if prior.peek().is_some_and(|r| r.0 == *key) && prior.next().unwrap().1 == *account {
                continue;
            }
            table
                .insert(key.as_bytes().as_slice(), value(account).as_slice())
                .map_err(db_err!("write shadow account"))?;
            #[cfg(all(test, target_os = "linux"))]
            recovery::after_row();
        }
        for (gone, _) in prior {
            table
                .remove(gone.as_bytes().as_slice())
                .map_err(db_err!("remove trailing shadow account"))?;
        }
    }
    audit(&table, &next.state.accounts)?;
    let companion = compact::encode(next, root);
    meta.insert(compact::KEY, companion.as_slice())
        .map_err(db_err!("write shadow metadata"))?;
    meta.insert(HEAD, next.last_finalized_hash.as_slice())
        .map_err(db_err!("advance shadow marker"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ChainStore;
    use qubit_core::{dev_genesis, ValidatorSetKeys};
    use redb::ReadableDatabase;

    #[test]
    fn update_reopen_abort_and_checkpoint_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.redb");
        let (state, mut block) = dev_genesis();
        let mut snap = ChainSnapshot::new(0, block.hash(), state.export_snapshot(), vec![], vec![]);
        let store = ChainStore::open(&path).unwrap();
        store
            .commit_genesis(&block, &snap, &ValidatorSetKeys::dev_derived())
            .unwrap();
        block.header.prev_hash = block.hash();
        block.header.height = 1;
        snap.finalized_height = 1;
        snap.last_finalized_hash = block.hash();
        snap.state.accounts.remove(1);
        snap.state.accounts[0].1.nonce += 1;
        snap.state
            .accounts
            .push((Address([255; 32]), Account::new(7)));
        store.commit_block(&block, &snap).unwrap();
        drop(store);
        let store = ChainStore::open(&path).unwrap();
        audit(
            &store.db.begin_read().unwrap().open_table(ROWS).unwrap(),
            &snap.state.accounts,
        )
        .unwrap();
        // With the marker intact, a corrupt untouched row must abort the
        // entire transaction, including the new block and full snapshot.
        let tx = store.db.begin_write().unwrap();
        tx.open_table(ROWS).unwrap().remove(&[255; 32][..]).unwrap();
        tx.commit().unwrap();
        let vote = qubit_core::VoteRecord {
            slot: qubit_core::VoteSlot {
                height: 2,
                round: 0,
                vote_type: qubit_core::VoteType::Precommit,
            },
            block_hash: [7; 32],
        };
        store.record_vote(&vote).unwrap();
        let mut bad = block.clone();
        bad.header.prev_hash = block.hash();
        bad.header.height = 2;
        let mut later = snap.clone();
        later.finalized_height = 2;
        later.last_finalized_hash = bad.hash();
        later.state.accounts[0].1.nonce += 1;
        assert!(matches!(
            store.commit_block(&bad, &later),
            Err(StorageError::InconsistentStore(_))
        ));
        drop(store);
        let store = ChainStore::open(&path).unwrap();
        assert_eq!(store.load_vote_records(0).unwrap(), vec![vote]);
        assert_eq!(store.load_snapshot().unwrap(), Some(snap.clone()));
        assert!(store.load_block(2).unwrap().is_none());
        store.install_checkpoint(&block, &snap).unwrap();
        store.commit_block(&bad, &later).unwrap();
        assert!(store.load_vote_records(0).unwrap().is_empty());
        audit(
            &store.db.begin_read().unwrap().open_table(ROWS).unwrap(),
            &later.state.accounts,
        )
        .unwrap();
    }
}

#[cfg(all(test, target_os = "linux"))]
mod recovery;
