//! Synthetic markers or a pre-certified development chain. A Trial owns the only write handle.
use super::*;
use crate::{check, marker};
use redb::{ReadableTableMetadata, WriteTransaction};

const HISTORY: TableDefinition<u64, &[u8]> = TableDefinition::new("history");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head(u64, [u8; 32]);

impl Head {
    fn of(s: &ChainSnapshot) -> Self {
        Self(s.finalized_height, s.last_finalized_hash)
    }
}

pub struct Trial {
    db: Database,
    cached: bool,
    head: Option<Head>,
    anchor: Head,
    hashes: Option<Vec<[u8; 32]>>,
}

impl Trial {
    pub fn new(db: Database, cached: bool) -> Self {
        Self {
            db,
            cached,
            head: None,
            anchor: Head(0, marker(0)),
            hashes: None,
        }
    }

    pub fn replay(db: Database, hashes: Vec<[u8; 32]>) -> Self {
        Self {
            anchor: Head(0, hashes[0]),
            hashes: Some(hashes),
            ..Self::new(db, true)
        }
    }

    fn expected(&self, height: u64) -> Option<[u8; 32]> {
        match &self.hashes {
            Some(chain) => chain.get(usize::try_from(height).ok()?).copied(),
            None => Some(marker(height)),
        }
    }

    // The fixture provides an independent checkpoint for full validation.
    pub fn verify(&self, s: &ChainSnapshot) {
        check(&self.db, Layout::Key, s);
    }

    pub fn validate(&mut self, s: &ChainSnapshot) {
        self.head = None;
        let saved = check(&self.db, Layout::Key, s);
        let root = |state| {
            qubit_core::StateMachine::from_snapshot(
                qubit_core::ValidatorSetKeys::dev_derived(),
                state,
            )
            .unwrap()
            .state_root()
        };
        assert_eq!(root(saved.state), root(s.state.clone()));
        let tx = self.db.begin_read().unwrap();
        let h = tx.open_table(HISTORY).unwrap();
        for (expected, row) in (self.anchor.0..).zip(h.iter().unwrap()) {
            let (k, v) = row.unwrap();
            assert_eq!(k.value(), expected);
            assert_eq!(
                v.value(),
                if expected == self.anchor.0 {
                    self.anchor.1
                } else {
                    self.expected(expected).unwrap()
                }
            );
        }
        assert_eq!(h.last().unwrap().unwrap().0.value(), s.finalized_height);
        assert_eq!(
            h.get(s.finalized_height).unwrap().unwrap().value(),
            s.last_finalized_hash
        );
        if self.cached {
            self.head = Some(Head::of(s));
        }
    }

    pub fn replace(&mut self, s: &ChainSnapshot) {
        let mut bytes = Vec::new();
        s.encode(&mut bytes);
        self.head = None;
        let mut tx = self.db.begin_write().unwrap();
        tx.set_two_phase_commit(true);
        tx.delete_table(ACCOUNTS).unwrap();
        tx.delete_table(PARTS).unwrap();
        tx.delete_table(HISTORY).unwrap();
        write_rows(
            &mut tx.open_table(PARTS).unwrap(),
            &mut tx.open_table(ACCOUNTS).unwrap(),
            s,
            &bytes,
            &[],
            true,
            &mut Stats::default(),
        );
        tx.open_table(HISTORY)
            .unwrap()
            .insert(s.finalized_height, &s.last_finalized_hash[..])
            .unwrap();
        tx.commit().unwrap();
        self.anchor = Head::of(s);
        self.validate(s);
    }

    pub fn append(
        &mut self,
        s: &ChainSnapshot,
        dirty: &[Address],
        parent: [u8; 32],
        finish: impl FnOnce(WriteTransaction) -> Result<(), &'static str>,
    ) -> Result<Option<Stats>, &'static str> {
        self.persist(s, dirty, parent, finish, s.state.accounts.len())
    }

    // Borrow the full account vector only for keyed lookups. Cloning the
    // small remainder keeps the real fixture intact during the transaction.
    pub fn delta(
        &mut self,
        s: &mut ChainSnapshot,
        dirty: &[Address],
        parent: [u8; 32],
        finish: impl FnOnce(WriteTransaction) -> Result<(), &'static str>,
    ) -> Result<Option<Stats>, &'static str> {
        let t = Instant::now();
        if !self.cached || dirty.windows(2).any(|w| w[0] >= w[1]) {
            return Err("delta precondition");
        }
        let rows = std::mem::take(&mut s.state.accounts);
        let mut partial = s.clone();
        s.state.accounts = rows;
        for addr in dirty {
            if let Ok(i) = s.state.accounts.binary_search_by_key(addr, |r| r.0) {
                partial.state.accounts.push(s.state.accounts[i].clone());
            }
        }
        let gather = t.elapsed().as_nanos();
        let mut outcome = self.persist(&partial, dirty, parent, finish, s.state.accounts.len())?;
        if let Some(st) = &mut outcome {
            st.encode += gather;
        }
        Ok(outcome)
    }

    fn persist(
        &mut self,
        s: &ChainSnapshot,
        dirty: &[Address],
        parent: [u8; 32],
        finish: impl FnOnce(WriteTransaction) -> Result<(), &'static str>,
        count: usize,
    ) -> Result<Option<Stats>, &'static str> {
        let t = Instant::now();
        let mut bytes = Vec::new();
        s.encode(&mut bytes);
        // This is a private scatter buffer, never a decodable snapshot.
        // Persist the actual count even when only a subset was encoded.
        let offset = account_offset(s);
        bytes[offset - 4..offset].copy_from_slice(&u32::try_from(count).unwrap().to_le_bytes());
        let mut st = Stats {
            encoded: bytes.len(),
            encode: t.elapsed().as_nanos(),
            ..Stats::default()
        };
        let next = Head::of(s);
        let start = Instant::now();
        let mut tx = self.db.begin_write().unwrap();
        tx.set_two_phase_commit(true);
        {
            let mut parts = tx.open_table(PARTS).unwrap();
            let mut accounts = tx.open_table(ACCOUNTS).unwrap();
            let mut history = tx.open_table(HISTORY).unwrap();
            let prev = if self.cached {
                self.head.ok_or("revalidate")?
            } else {
                let t = Instant::now();
                let old = join(&parts, Some(&accounts));
                st.rebuild = t.elapsed().as_nanos();
                let t = Instant::now();
                let head = Head::of(&ChainSnapshot::decode(&old).map_err(|_| "decode")?);
                st.decode = t.elapsed().as_nanos();
                head
            };
            // Detect stale metadata even on a warm hit. Untouched balances are
            // checked against the checkpoint on reopen, not on every append.
            let prefix = parts.get(0).unwrap().ok_or("metadata")?;
            let p = prefix.value();
            if p.len() < 48
                || p[..4] != 11u32.to_le_bytes()
                || p[4..12] != prev.0.to_le_bytes()
                || p[12..44] != prev.1
                || accounts.len().unwrap()
                    != u32::from_le_bytes(p[p.len() - 4..].try_into().unwrap()) as u64
                || history
                    .last()
                    .unwrap()
                    .is_none_or(|(k, v)| k.value() != prev.0 || v.value() != prev.1)
            {
                return Err("metadata");
            }
            drop(prefix);
            if next.0 <= prev.0 {
                return if history
                    .get(next.0)
                    .unwrap()
                    .is_some_and(|v| v.value() == next.1)
                {
                    Ok(None)
                } else {
                    Err("conflict")
                };
            }
            if prev.0.checked_add(1) != Some(next.0)
                || parent != prev.1
                || Some(next.1) != self.expected(next.0)
            {
                return Err("extension");
            }
            write_rows(&mut parts, &mut accounts, s, &bytes, dirty, false, &mut st);
            if accounts.len().unwrap() != count as u64 {
                return Err("dirty count");
            }
            history.insert(next.0, &next.1[..]).unwrap();
        }
        // A failed commit may have an uncertain outcome. Require a verified
        // reopen before using the fast path again.
        self.head = None;
        finish(tx)?;
        if self.cached {
            self.head = Some(next)
        }
        st.total = start.elapsed().as_nanos();
        Ok(Some(st))
    }
}

pub fn commit(tx: WriteTransaction) -> Result<(), &'static str> {
    tx.commit().map_err(|_| "commit")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{edit, fixture, CASES};

    #[test]
    fn replay_conflicts_and_checkpoint_replacement() {
        for cached in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut trial = Trial::new(Database::create(dir.path().join("test")).unwrap(), cached);
            let mut s = fixture(1000, 71);
            trial.replace(&s);
            let mut first = s.clone();
            for case in CASES {
                let parent = s.last_finalized_hash;
                let dirty = edit(&mut s, 71, case, 0);
                assert!(trial.append(&s, &dirty, parent, commit).unwrap().is_some());
                trial.verify(&s);
                if case == "idle" {
                    first = s.clone()
                }
            }
            for mut replay in [first, s.clone()] {
                assert!(trial
                    .append(&replay, &[], marker(0), commit)
                    .unwrap()
                    .is_none());
                replay.last_finalized_hash = [9; 32];
                assert!(matches!(
                    trial.append(&replay, &[], marker(0), commit),
                    Err("conflict")
                ));
            }
            trial.verify(&s);
            let mut copy = fixture(1000, 81);
            copy.finalized_height = s.finalized_height;
            copy.last_finalized_hash = [7; 32];
            trial.replace(&copy);
            assert!(matches!(
                trial.append(&s, &[], marker(0), commit),
                Err("conflict")
            ));
            let mut next = copy.clone();
            let dirty = edit(&mut next, 81, "hot", 0);
            assert!(matches!(
                trial.append(&next, &dirty, s.last_finalized_hash, commit),
                Err("extension")
            ));
            let mut gap = next.clone();
            edit(&mut gap, 81, "idle", 0);
            assert!(matches!(
                trial.append(&gap, &[], copy.last_finalized_hash, commit),
                Err("extension")
            ));
            trial.verify(&copy);
            trial
                .append(&next, &dirty, copy.last_finalized_hash, commit)
                .unwrap();
            trial.validate(&next);
        }
    }

    #[test]
    fn uncertain_outcomes_require_revalidation() {
        for cached in [false, true] {
            for durable in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("test");
                let mut trial = Trial::new(Database::create(&path).unwrap(), cached);
                let s = fixture(1000, 7);
                trial.replace(&s);
                let mut next = s.clone();
                let dirty = edit(&mut next, 7, "insert", 0);
                let result = trial.append(&next, &dirty, marker(0), |tx| {
                    if durable {
                        tx.commit().unwrap()
                    } else {
                        tx.abort().unwrap()
                    }
                    Err("unknown")
                });
                assert!(matches!(result, Err("unknown")));
                if cached {
                    assert!(matches!(
                        trial.append(&next, &dirty, marker(0), commit),
                        Err("revalidate")
                    ))
                }
                drop(trial);
                let mut trial = Trial::new(Database::open(&path).unwrap(), cached);
                trial.validate(if durable { &next } else { &s });
                assert_eq!(
                    trial
                        .append(&next, &dirty, marker(0), commit)
                        .unwrap()
                        .is_none(),
                    durable
                );
                trial.verify(&next);
            }
        }
    }

    #[test]
    fn damaged_checkpoint_or_history_fails_reopen() {
        for cached in [false, true] {
            for history in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("test");
                let mut trial = Trial::new(Database::create(&path).unwrap(), cached);
                let mut s = fixture(1000, 7);
                trial.replace(&s);
                for i in 0..2 {
                    edit(&mut s, 7, "idle", 0);
                    trial.append(&s, &[], marker(i), commit).unwrap();
                }
                let tx = trial.db.begin_write().unwrap();
                if history {
                    tx.open_table(HISTORY)
                        .unwrap()
                        .insert(1, &[0; 32][..])
                        .unwrap();
                } else {
                    tx.open_table(ACCOUNTS)
                        .unwrap()
                        .insert(s.state.accounts[0].0.as_bytes().as_slice(), &[0; 24][..])
                        .unwrap();
                }
                tx.commit().unwrap();
                drop(trial);
                let mut trial = Trial::new(Database::open(&path).unwrap(), cached);
                assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || trial.validate(&s)
                ))
                .is_err());
                assert_eq!(trial.head, None);
            }
        }
    }
}
