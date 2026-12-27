use super::{Input, Pair, Pool, PoolError};
use crate::{Address, Amount, CoreError, Decode, Encode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Deposit {
        limits: Pair,
        min_shares: Amount,
    },
    Withdraw {
        shares: Amount,
        minimum: Pair,
    },
    Swap {
        input: Input,
        amount: Amount,
        min_out: Amount,
        deadline: u64,
    },
}

impl Encode for Action {
    fn encode(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Deposit { limits, min_shares } => {
                0u8.encode(out);
                limits.native.encode(out);
                limits.secondary.encode(out);
                min_shares.encode(out);
            }
            Self::Withdraw { shares, minimum } => {
                1u8.encode(out);
                shares.encode(out);
                minimum.native.encode(out);
                minimum.secondary.encode(out);
            }
            Self::Swap {
                input,
                amount,
                min_out,
                deadline,
            } => {
                2u8.encode(out);
                u8::from(input == Input::Secondary).encode(out);
                amount.encode(out);
                min_out.encode(out);
                deadline.encode(out);
            }
        }
    }
}

impl Decode for Action {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (kind, mut off) = u8::decode(buf)?;
        macro_rules! take {
            ($t:ty) => {{
                let (value, n) = <$t>::decode(&buf[off..])?;
                off += n;
                value
            }};
        }
        let action = match kind {
            0 => Self::Deposit {
                limits: Pair {
                    native: take!(Amount),
                    secondary: take!(Amount),
                },
                min_shares: take!(Amount),
            },
            1 => Self::Withdraw {
                shares: take!(Amount),
                minimum: Pair {
                    native: take!(Amount),
                    secondary: take!(Amount),
                },
            },
            2 => Self::Swap {
                input: match take!(u8) {
                    0 => Input::Native,
                    1 => Input::Secondary,
                    _ => return Err(CoreError::InvalidEncoding),
                },
                amount: take!(Amount),
                min_out: take!(Amount),
                deadline: take!(u64),
            },
            _ => return Err(CoreError::InvalidEncoding),
        };
        Ok((action, off))
    }
}

pub(crate) struct Settlement {
    pub(crate) wallet: Pair,
    owner: Address,
    shares: Amount,
    reserves: Pair,
    total: Amount,
}

impl Pool {
    // A transaction can change only the signer's position. Previewing on
    // that position avoids copying the entire provider map for every vote.
    pub(crate) fn plan(
        &self,
        owner: Address,
        mut wallet: Pair,
        action: Action,
        height: u64,
    ) -> Result<Settlement, PoolError> {
        let mut next = Pool {
            reserves: self.reserves,
            total: self.total,
            ..Default::default()
        };
        if let Some(&shares) = self.shares.get(&owner) {
            next.shares.insert(owner, shares);
        }
        match action {
            Action::Deposit { limits, min_shares } => {
                next.deposit(owner, &mut wallet, limits, min_shares)?;
            }
            Action::Withdraw { shares, minimum } => {
                next.withdraw(owner, &mut wallet, shares, minimum)?;
            }
            Action::Swap {
                input,
                amount,
                min_out,
                deadline,
            } => {
                next.swap(&mut wallet, input, amount, min_out, deadline, height)?;
            }
        }
        Ok(Settlement {
            wallet,
            owner,
            shares: next.shares_of(owner),
            reserves: next.reserves,
            total: next.total,
        })
    }

    pub(crate) fn commit(&mut self, change: Settlement) -> Pair {
        self.total = change.total;
        self.reserves = change.reserves;
        if change.shares == 0 {
            self.shares.remove(&change.owner);
        } else {
            self.shares.insert(change.owner, change.shares);
        }
        change.wallet
    }
}
