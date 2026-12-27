//! Standalone ledger encoding. No live snapshot schema includes this yet.

use super::Ledger;
use crate::{Address, Amount, CoreError, Decode, Encode, ADDRESS_LEN};
use std::collections::BTreeMap;

impl<const CAP: Amount> Encode for Ledger<CAP> {
    fn encode(&self, out: &mut Vec<u8>) {
        self.minted.encode(out);
        self.burned.encode(out);
        (self.balances.len() as u64).encode(out);
        for (address, balance) in &self.balances {
            address.0.encode(out);
            balance.encode(out);
        }
    }
}

impl<const CAP: Amount> Decode for Ledger<CAP> {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (minted, mut off) = Amount::decode(buf)?;
        let (burned, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (count, n) = u64::decode(&buf[off..])?;
        off += n;
        // Bound work by the actual bytes before allocating any rows.
        const ROW: usize = ADDRESS_LEN + std::mem::size_of::<Amount>();
        if count > ((buf.len() - off) / ROW) as u64 {
            return Err(CoreError::BufferTooShort);
        }
        let mut balances = BTreeMap::new();
        for _ in 0..count {
            let (bytes, n) = <[u8; ADDRESS_LEN]>::decode(&buf[off..])?;
            off += n;
            let address = Address(bytes);
            if balances
                .last_key_value()
                .is_some_and(|(&last, _)| last >= address)
            {
                return Err(CoreError::InvalidEncoding);
            }
            let (value, n) = Amount::decode(&buf[off..])?;
            off += n;
            balances.insert(address, value);
        }
        let ledger =
            Self::restore(balances, minted, burned).map_err(|_| CoreError::InvalidEncoding)?;
        Ok((ledger, off))
    }
}
