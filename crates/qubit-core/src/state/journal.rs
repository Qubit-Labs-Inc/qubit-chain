//! Test-only native account journal. No changes to canonical state or storage.
use super::{Account, Address, BTreeMap, Block, CoreError, StateMachine};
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

    fn finish(&mut self) -> Vec<Address> {
        self.before
            .take()
            .unwrap()
            .into_iter()
            .filter_map(|(key, old)| (old.as_ref() != self.rows.get(&key)).then_some(key))
            .collect()
    }
}

impl StateMachine {
    /// Offline replay only. The existing staged clone inherits an empty journal.
    /// A rejected block drops that clone, so no partial changes escape.
    pub fn apply_block_tracked(&mut self, block: &Block) -> Result<Vec<Address>, CoreError> {
        assert!(self.accounts.before.is_none());
        self.accounts.before = Some(BTreeMap::new());
        let result = self.apply_block(block);
        let keys = self.accounts.finish();
        result.map(|()| keys)
    }

    #[cfg(test)]
    pub(super) fn audit_block(&mut self, block: &Block) {
        let mut control = self.clone();
        control.apply_block(block).unwrap();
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
        let keys = self.accounts.finish();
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
