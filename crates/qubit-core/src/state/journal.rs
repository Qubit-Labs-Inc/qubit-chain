//! First-write undo journal for native accounts. No changes to canonical state or storage.
use super::{Account, Address, BTreeMap};
#[cfg(any(test, feature = "test-account-changes"))]
use super::{Block, CoreError, StateMachine};
use std::collections::btree_map::Entry;
use std::ops::Deref;

#[derive(Clone, Debug, Default)]
pub(super) struct Accounts {
    rows: BTreeMap<Address, Account>,
    before: Option<BTreeMap<Address, Option<Account>>>,
}

// Provide ordinary reads, but deliberately no DerefMut. New ways of mutating
// the account map must handle tracking to compile in the replay suite.
impl Deref for Accounts {
    type Target = BTreeMap<Address, Account>;
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

impl Accounts {
    fn touch(&mut self, key: Address) {
        if let Some(before) = &mut self.before {
            before
                .entry(key)
                .or_insert_with(|| self.rows.get(&key).cloned());
        }
    }

    pub(super) fn entry(&mut self, key: Address) -> Entry<'_, Address, Account> {
        self.touch(key);
        self.rows.entry(key)
    }

    pub(super) fn insert(&mut self, key: Address, row: Account) {
        self.touch(key);
        self.rows.insert(key, row);
    }

    #[cfg(test)]
    pub(super) fn get_mut(&mut self, key: &Address) -> Option<&mut Account> {
        self.touch(*key);
        self.rows.get_mut(key)
    }

    #[cfg(test)]
    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut Account> {
        assert!(self.before.is_none(), "fixture setup only");
        self.rows.values_mut()
    }

    pub(super) fn begin(&mut self) {
        assert!(self.before.is_none());
        self.before = Some(BTreeMap::new());
    }

    pub(super) fn rollback(&mut self) {
        for (key, old) in self.before.take().unwrap() {
            if let Some(row) = old {
                self.rows.insert(key, row);
            } else {
                self.rows.remove(&key);
            }
        }
    }

    pub(super) fn finish(&mut self, tracked: bool) -> Vec<Address> {
        let before = self.before.take().unwrap();
        if !tracked {
            return Vec::new();
        }
        before
            .into_iter()
            .filter_map(|(key, old)| (old.as_ref() != self.rows.get(&key)).then_some(key))
            .collect()
    }
}

#[cfg(any(test, feature = "test-account-changes"))]
impl StateMachine {
    /// Offline replay can also inspect the sorted net changes.
    pub fn apply_block_tracked(&mut self, block: &Block) -> Result<Vec<Address>, CoreError> {
        self.execute(block, true)
    }

    #[cfg(test)]
    pub(super) fn audit_block(&mut self, block: &Block) {
        let before = self.export_snapshot();
        let root = self.preview_state_root_after_proposal(block);
        assert_eq!(self.preview_proposal(block), root);
        assert_eq!(self.export_snapshot(), before);
        let mut control = self.clone();
        control.apply_block_contents(block, true).unwrap();
        assert_eq!(control.state_root(), block.header.state_root);
        let expected = self.diff_accounts(control.accounts());
        assert_eq!(self.apply_block_tracked(block).unwrap(), expected);
        assert_eq!(self.export_snapshot(), control.export_snapshot());
    }

    #[cfg(test)]
    pub(super) fn audit_changes(&mut self, run: impl FnOnce(&mut Self)) -> Vec<Address> {
        let before = self.accounts().clone();
        assert!(self.accounts.before.is_none());
        self.accounts.before = Some(BTreeMap::new());
        run(self);
        let keys = self.accounts.finish(true);
        assert_eq!(keys, self.diff_accounts(&before));
        keys
    }

    #[cfg(test)]
    fn diff_accounts(&self, before: &BTreeMap<Address, Account>) -> Vec<Address> {
        let expected: std::collections::BTreeSet<_> = before
            .keys()
            .chain(self.accounts().keys())
            .filter(|k| before.get(k) != self.account(k))
            .copied()
            .collect();
        expected.into_iter().collect()
    }
}
