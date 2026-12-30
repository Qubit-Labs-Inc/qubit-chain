//! Prototype for #60. The transaction layer must supply authenticated addresses.
//! No public mint path exists after the initial credit.

use super::{Address, Amount, AssetError, BTreeMap, Ledger, SECONDARY_ID};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    name: String,
    symbol: String,
    decimals: u8,
}

impl Metadata {
    #[cfg(feature = "token-rehearsal")]
    pub fn example() -> Self {
        Self {
            name: "Rehearsal Token".into(),
            symbol: "TEST".into(),
            decimals: 9,
        }
    }

    fn validate(&self) -> Result<(), Error> {
        // Keep the first format unambiguous across clients without Unicode normalization.
        let name_ok = (1..=64).contains(&self.name.len())
            && self.name.trim() == self.name
            && self.name.bytes().all(|b| b == b' ' || b.is_ascii_graphic());
        let symbol_ok = (2..=12).contains(&self.symbol.len())
            && self.symbol != "QBT"
            && self.symbol.as_bytes()[0].is_ascii_uppercase()
            && self
                .symbol
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        if !name_ok || !symbol_ok || self.decimals > 18 {
            return Err(Error::InvalidMetadata);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Token {
    creator: Address,
    metadata: Metadata,
    ledger: Ledger<{ Amount::MAX }>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::state) struct TokenRegistry(BTreeMap<u32, Token>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    InvalidMetadata,
    Exhausted,
    UnknownAsset,
    Accounting(AssetError),
}

impl TokenRegistry {
    fn create(
        &mut self,
        creator: Address,
        metadata: Metadata,
        supply: Amount,
    ) -> Result<u32, Error> {
        let id = self.check_creation(&metadata, supply)?;
        let mut ledger = Ledger::default();
        ledger.mint(creator, supply).map_err(Error::Accounting)?;
        let token = Token {
            creator,
            metadata,
            ledger,
        };
        self.0.insert(id, token);
        Ok(id)
    }

    fn check_creation(&self, metadata: &Metadata, supply: Amount) -> Result<u32, Error> {
        metadata.validate()?;
        if supply == 0 {
            return Err(Error::Accounting(AssetError::ZeroAmount));
        }
        // Entries are permanent. Deriving the next ID avoids a second counter
        // that could disagree with the registry after snapshot restoration.
        let last = self.0.last_key_value().map_or(SECONDARY_ID, |(&id, _)| id);
        last.checked_add(1).ok_or(Error::Exhausted)
    }

    fn transfer(
        &mut self,
        id: u32,
        sender: Address,
        recipient: Address,
        amount: Amount,
    ) -> Result<(), Error> {
        self.0
            .get_mut(&id)
            .ok_or(Error::UnknownAsset)?
            .ledger
            .transfer(sender, recipient, amount)
            .map_err(Error::Accounting)
    }
}

mod codec;
mod execution;
#[cfg(test)]
mod tests;
