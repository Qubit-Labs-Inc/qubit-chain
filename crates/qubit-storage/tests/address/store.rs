//! Disposable layouts only. Neither the node nor ChainStore opens these tables.
use qubit_core::{Address, ChainSnapshot, Encode};
use redb::{Database, ReadableDatabase, ReadableTable, TableDefinition};
use std::time::Instant;

const PARTS: TableDefinition<u64, &[u8]> = TableDefinition::new("parts");
const ACCOUNTS: TableDefinition<&[u8], &[u8]> = TableDefinition::new("accounts");
const CHUNK: usize = 65536;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Layout {
    Full,
    Chunk,
    Key,
}

fn join(
    parts: &impl ReadableTable<u64, &'static [u8]>,
    accounts: Option<&impl ReadableTable<&'static [u8], &'static [u8]>>,
) -> Vec<u8> {
    let mut data = Vec::new();
    for (i, row) in parts.iter().unwrap().enumerate() {
        let (k, v) = row.unwrap();
        assert_eq!(k.value(), i as u64);
        data.extend_from_slice(v.value());
        if i == 0 {
            if let Some(table) = accounts {
                for entry in table.iter().unwrap() {
                    let (addr, value) = entry.unwrap();
                    assert_eq!((addr.value().len(), value.value().len()), (32, 24));
                    data.extend_from_slice(addr.value());
                    data.extend_from_slice(value.value());
                }
            }
        }
    }
    data
}

pub fn read(db: &Database, layout: Layout) -> Vec<u8> {
    let tx = db.begin_read().unwrap();
    let parts = tx.open_table(PARTS).unwrap();
    let accounts = (layout == Layout::Key).then(|| tx.open_table(ACCOUNTS).unwrap());
    join(&parts, accounts.as_ref())
}

#[derive(Default)]
pub struct Stats {
    pub encode: u128,
    pub encoded: usize,
    pub inserted: usize,
    pub removed: usize,
    pub rebuild: u128,
    pub decode: u128,
    pub total: u128,
}

pub fn persist(
    db: &Database,
    layout: Layout,
    snap: &ChainSnapshot,
    dirty: &[Address],
    abort: bool,
) -> Stats {
    // Same canonical export for every format, outside the timer as in #44.
    let mut bytes = Vec::new();
    snap.encode(&mut bytes);
    let mut stats = Stats::default();
    let start = Instant::now();
    let mut tx = db.begin_write().unwrap();
    tx.set_two_phase_commit(true);
    {
        let mut parts = tx.open_table(PARTS).unwrap();
        let mut accounts = (layout == Layout::Key).then(|| tx.open_table(ACCOUNTS).unwrap());
        let t = Instant::now();
        let old = join(&parts, accounts.as_ref());
        stats.rebuild = t.elapsed().as_nanos();
        if !old.is_empty() {
            let t = Instant::now();
            let prev = ChainSnapshot::decode(&old).unwrap();
            assert_eq!(prev.finalized_height + 1, snap.finalized_height);
            assert_eq!(
                prev.last_finalized_hash,
                super::marker(prev.finalized_height)
            );
            drop(prev);
            stats.decode = t.elapsed().as_nanos();
        } else {
            assert_eq!(snap.finalized_height, 0);
        }
        if let Some(table) = accounts.as_mut() {
            write_rows(
                &mut parts,
                table,
                snap,
                &bytes,
                dirty,
                old.is_empty(),
                &mut stats,
            );
        } else {
            let width = if layout == Layout::Full {
                usize::MAX
            } else {
                CHUNK
            };
            for (i, part) in bytes.chunks(width).enumerate() {
                let pos = i * width;
                if layout == Layout::Chunk
                    && old.get(pos..(pos + width).min(old.len())) == Some(part)
                {
                    continue;
                }
                parts.insert(i as u64, part).unwrap();
                stats.inserted += part.len();
            }
            for i in bytes.len().div_ceil(width)..old.len().div_ceil(width) {
                parts.remove(i as u64).unwrap();
                stats.removed += 8;
            }
        }
    }
    if abort {
        tx.abort().unwrap()
    } else {
        tx.commit().unwrap()
    }
    stats.total = start.elapsed().as_nanos();
    stats
}

fn account_offset(snap: &ChainSnapshot) -> usize {
    assert_eq!(snap.schema_version, 11);
    44 + 32 + 4 + 12 * snap.state.protocol.activations().len() + 4
}

fn write_rows(
    parts: &mut redb::Table<u64, &[u8]>,
    table: &mut redb::Table<&[u8], &[u8]>,
    snap: &ChainSnapshot,
    bytes: &[u8],
    dirty: &[Address],
    initial: bool,
    stats: &mut Stats,
) {
    // Schema 11 dev fixture: head, chain ID, schedule, account count.
    let offset = account_offset(snap);
    let rows = &snap.state.accounts;
    let prefix = &bytes[..offset];
    let suffix = &bytes[offset + 56 * rows.len()..];
    parts.insert(0, prefix).unwrap();
    stats.inserted += prefix.len();
    if initial {
        parts.insert(1, suffix).unwrap();
        stats.inserted += suffix.len();
        for row in bytes[offset..bytes.len() - suffix.len()]
            .as_chunks::<56>()
            .0
        {
            assert!(table.insert(&row[..32], &row[32..]).unwrap().is_none());
            stats.inserted += 56;
        }
    } else {
        let changed = parts.get(1).unwrap().unwrap().value() != suffix;
        if changed {
            parts.insert(1, suffix).unwrap();
            stats.inserted += suffix.len();
        }
        for addr in dirty {
            match rows.binary_search_by_key(addr, |r| r.0) {
                Ok(i) => {
                    let pos = offset + i * 56;
                    assert_eq!(&bytes[pos..pos + 32], addr.as_bytes());
                    table
                        .insert(&addr.0[..], &bytes[pos + 32..pos + 56])
                        .unwrap();
                    stats.inserted += 56;
                }
                Err(_) => {
                    assert!(table.remove(&addr.0[..]).unwrap().is_some());
                    stats.removed += 32;
                }
            }
        }
    }
}

#[path = "heads.rs"]
mod heads;
pub use heads::{commit, Trial};
