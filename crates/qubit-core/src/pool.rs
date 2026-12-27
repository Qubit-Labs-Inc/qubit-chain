//! Isolated constant-product pool for a fixed native/secondary pair.
//! No live version instantiates this pool. Callers must supply authenticated
//! balances after reserving native transaction fees.

use crate::{Address, Amount};
use std::collections::BTreeMap;

mod codec;
mod math;
use math::{geometric_mean, product, ratio, required};

/// Unowned shares can never be withdrawn, even by the first depositor.
const LOCKED: Amount = 1_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Pair {
    pub native: Amount,
    pub secondary: Amount,
}

impl Pair {
    fn add(self, other: Self) -> Result<Self, PoolError> {
        Ok(Self {
            native: self.native.checked_add(other.native).ok_or(Overflow)?,
            secondary: self
                .secondary
                .checked_add(other.secondary)
                .ok_or(Overflow)?,
        })
    }
    fn subtract(self, other: Self) -> Result<Self, PoolError> {
        Ok(Self {
            native: self
                .native
                .checked_sub(other.native)
                .ok_or(InsufficientFunds)?,
            secondary: self
                .secondary
                .checked_sub(other.secondary)
                .ok_or(InsufficientFunds)?,
        })
    }
    fn positive(self) -> Result<(), PoolError> {
        if self.native == 0 || self.secondary == 0 {
            Err(TooSmall)
        } else {
            Ok(())
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    Native,
    Secondary,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PoolError {
    Empty,
    TooSmall,
    InsufficientFunds,
    InsufficientShares,
    Slippage,
    Expired,
    Overflow,
    Invariant,
}
use PoolError::*;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Pool {
    reserves: Pair,
    total: Amount,
    shares: BTreeMap<Address, Amount>,
}

impl Pool {
    pub fn reserves(&self) -> Pair {
        self.reserves
    }
    pub fn total_shares(&self) -> Amount {
        self.total
    }
    pub fn shares_of(&self, owner: Address) -> Amount {
        self.shares.get(&owner).copied().unwrap_or_default()
    }

    /// Only the proportional amounts are taken. The depositor keeps any
    /// surplus on the non-limiting side instead of donating it to the pool.
    pub fn deposit(
        &mut self,
        owner: Address,
        wallet: &mut Pair,
        limits: Pair,
        min_shares: Amount,
    ) -> Result<(Pair, Amount), PoolError> {
        limits.positive()?;
        let (paid, issued, total) = if self.total == 0 {
            let total = geometric_mean(limits.native, limits.secondary);
            (limits, total.checked_sub(LOCKED).ok_or(TooSmall)?, total)
        } else {
            let r = self.reserves;
            // Pick the limiting side before division. The unused side's
            // theoretical share count could exceed the wire width.
            let issued =
                if product(limits.native, r.secondary) <= product(limits.secondary, r.native) {
                    ratio(limits.native, self.total, r.native)
                } else {
                    ratio(limits.secondary, self.total, r.secondary)
                }
                .ok_or(Overflow)?;
            let total = self.total.checked_add(issued).ok_or(Overflow)?;
            let paid = Pair {
                native: required(issued, r.native, self.total).ok_or(Overflow)?,
                secondary: required(issued, r.secondary, self.total).ok_or(Overflow)?,
            };
            (paid, issued, total)
        };
        if issued == 0 {
            return Err(TooSmall);
        }
        if issued < min_shares {
            return Err(Slippage);
        }
        let owned = self.shares_of(owner).checked_add(issued).ok_or(Overflow)?;
        let reserves = self.reserves.add(paid)?;
        let remaining = wallet.subtract(paid)?;
        self.reserves = reserves;
        self.total = total;
        self.shares.insert(owner, owned);
        *wallet = remaining;
        Ok((paid, issued))
    }

    pub fn withdraw(
        &mut self,
        owner: Address,
        wallet: &mut Pair,
        shares: Amount,
        minimum: Pair,
    ) -> Result<Pair, PoolError> {
        if shares == 0 {
            return Err(TooSmall);
        }
        let left = self
            .shares_of(owner)
            .checked_sub(shares)
            .ok_or(InsufficientShares)?;
        let payout = Pair {
            native: ratio(shares, self.reserves.native, self.total).ok_or(Overflow)?,
            secondary: ratio(shares, self.reserves.secondary, self.total).ok_or(Overflow)?,
        };
        payout.positive()?;
        if payout.native < minimum.native || payout.secondary < minimum.secondary {
            return Err(Slippage);
        }
        let credited = wallet.add(payout)?;
        let remaining = self.reserves.subtract(payout)?;
        let total = self
            .total
            .checked_sub(shares)
            .filter(|&n| n >= LOCKED)
            .ok_or(Invariant)?;
        if left == 0 {
            self.shares.remove(&owner);
        } else {
            self.shares.insert(owner, left);
        }
        self.reserves = remaining;
        self.total = total;
        *wallet = credited;
        Ok(payout)
    }

    /// Prototype with no swap fee. Rounding down the output preserves the
    /// product, including when a trade is much smaller than either reserve.
    pub fn quote(&self, input: Input, amount: Amount) -> Result<Amount, PoolError> {
        if self.total == 0 {
            return Err(Empty);
        }
        if amount == 0 {
            return Err(TooSmall);
        }
        let r = self.reserves;
        let (x, y) = match input {
            Input::Native => (r.native, r.secondary),
            Input::Secondary => (r.secondary, r.native),
        };
        let out = ratio(amount, y, x.checked_add(amount).ok_or(Overflow)?).ok_or(Overflow)?;
        if out == 0 {
            return Err(TooSmall);
        }
        Ok(out)
    }

    pub fn swap(
        &mut self,
        wallet: &mut Pair,
        input: Input,
        amount: Amount,
        min_out: Amount,
        deadline: u64,
        height: u64,
    ) -> Result<Amount, PoolError> {
        if height > deadline {
            return Err(Expired);
        }
        let out = self.quote(input, amount)?;
        if out < min_out {
            return Err(Slippage);
        }
        let (paid, received) = match input {
            Input::Native => (
                Pair {
                    native: amount,
                    secondary: 0,
                },
                Pair {
                    native: 0,
                    secondary: out,
                },
            ),
            Input::Secondary => (
                Pair {
                    native: 0,
                    secondary: amount,
                },
                Pair {
                    native: out,
                    secondary: 0,
                },
            ),
        };
        let next = wallet.subtract(paid)?.add(received)?;
        let old = self.reserves;
        let reserves = old.add(paid)?.subtract(received)?;
        if product(reserves.native, reserves.secondary) < product(old.native, old.secondary) {
            return Err(Invariant);
        }
        self.reserves = reserves;
        *wallet = next;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
