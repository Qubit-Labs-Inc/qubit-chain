//! One ledger per protocol-defined secondary asset. Native balances remain
//! in Account. The issuance limit is a protocol constant, never supplied by
//! a transaction or a snapshot.

use crate::{Address, Amount};
use std::collections::BTreeMap;

mod codec;
// This slot has no issuance rule. The only bound here is the wire width.
pub(super) const SECONDARY_ID: u32 = 1;
pub(super) type Secondary = Ledger<{ Amount::MAX }>;

impl super::StateMachine {
    pub fn asset_balance(&self, asset_id: u32, owner: Address) -> Option<Amount> {
        #[cfg(test)]
        if asset_id > SECONDARY_ID && self.chain_id == super::TOKEN_FIXTURE {
            return self.issued.balance(asset_id, owner);
        }
        (asset_id == SECONDARY_ID && self.upgrades.v6.is_some()).then(|| self.assets.balance(owner))
    }
    pub fn asset_supply(&self, asset_id: u32) -> Option<Amount> {
        #[cfg(test)]
        if asset_id > SECONDARY_ID && self.chain_id == super::TOKEN_FIXTURE {
            return self.issued.supply(asset_id);
        }
        (asset_id == SECONDARY_ID && self.upgrades.v6.is_some()).then(|| self.assets.supply())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Ledger<const CAP: Amount> {
    balances: BTreeMap<Address, Amount>,
    minted: Amount,
    burned: Amount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AssetError {
    ZeroAmount,
    InsufficientBalance,
    CapExceeded,
    InvalidSupply,
}

impl<const CAP: Amount> Ledger<CAP> {
    pub(super) fn balance(&self, owner: Address) -> Amount {
        self.balances.get(&owner).copied().unwrap_or_default()
    }

    pub(super) fn supply(&self) -> Amount {
        // Construction and every burn maintain burned <= minted.
        self.minted - self.burned
    }

    /// Validate all accounting before accepting restored balances. A zero
    /// row would give the same logical state two different encodings.
    #[cfg(test)]
    pub(super) fn restore(
        balances: BTreeMap<Address, Amount>,
        minted: Amount,
        burned: Amount,
    ) -> Result<Self, AssetError> {
        Self::restore_with_reserve(balances, minted, burned, 0)
    }
    fn restore_with_reserve(
        balances: BTreeMap<Address, Amount>,
        minted: Amount,
        burned: Amount,
        reserve: Amount,
    ) -> Result<Self, AssetError> {
        if minted > CAP {
            return Err(AssetError::CapExceeded);
        }
        let total = balances.values().try_fold(reserve, |sum, &value| {
            if value == 0 {
                return Err(AssetError::ZeroAmount);
            }
            sum.checked_add(value).ok_or(AssetError::InvalidSupply)
        })?;
        if minted.checked_sub(burned) != Some(total) {
            return Err(AssetError::InvalidSupply);
        }
        Ok(Self {
            balances,
            minted,
            burned,
        })
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn mint(&mut self, to: Address, amount: Amount) -> Result<(), AssetError> {
        if amount == 0 {
            return Err(AssetError::ZeroAmount);
        }
        // Burning reduces circulating supply without reopening issuance.
        let minted = self
            .minted
            .checked_add(amount)
            .filter(|&n| n <= CAP)
            .ok_or(AssetError::CapExceeded)?;
        let credit = self.credit_balance(to, amount)?;
        self.balances.insert(to, credit);
        self.minted = minted;
        Ok(())
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn burn(&mut self, from: Address, amount: Amount) -> Result<(), AssetError> {
        let remaining = self.debit_balance(from, amount)?;
        let burned = self
            .burned
            .checked_add(amount)
            .filter(|&n| n <= self.minted)
            .ok_or(AssetError::InvalidSupply)?;
        self.set_balance(from, remaining);
        self.burned = burned;
        Ok(())
    }

    pub(super) fn transfer(
        &mut self,
        from: Address,
        to: Address,
        amount: Amount,
    ) -> Result<(), AssetError> {
        let remaining = self.debit_balance(from, amount)?;
        // A self-transfer still needs funds. Crediting the original balance
        // after debiting the same address would create coins.
        if from == to {
            return Ok(());
        }
        let credit = self.credit_balance(to, amount)?;
        self.set_balance(from, remaining);
        self.balances.insert(to, credit);
        Ok(())
    }

    fn debit_balance(&self, from: Address, amount: Amount) -> Result<Amount, AssetError> {
        if amount == 0 {
            return Err(AssetError::ZeroAmount);
        }
        self.balance(from)
            .checked_sub(amount)
            .ok_or(AssetError::InsufficientBalance)
    }

    fn credit_balance(&self, to: Address, amount: Amount) -> Result<Amount, AssetError> {
        self.balance(to)
            .checked_add(amount)
            .ok_or(AssetError::InvalidSupply)
    }

    pub(super) fn set_balance(&mut self, from: Address, remaining: Amount) {
        if remaining == 0 {
            self.balances.remove(&from);
        } else {
            self.balances.insert(from, remaining);
        }
    }
}

// Exercise the proposed registry without changing any live state or wire format.
#[cfg(test)]
pub(super) mod issued;
#[cfg(test)]
mod tests;
