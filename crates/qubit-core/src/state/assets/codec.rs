//! V6 ledger bytes are preserved. V7 also counts funds held by the pool.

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
        Self::decode_with_reserve(buf, 0)
    }
}
impl<const CAP: Amount> Ledger<CAP> {
    pub(in crate::state) fn decode_with_reserve(
        buf: &[u8],
        reserve: Amount,
    ) -> Result<(Self, usize), CoreError> {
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
        let ledger = Self::restore_with_reserve(balances, minted, burned, reserve)
            .map_err(|_| CoreError::InvalidEncoding)?;
        Ok((ledger, off))
    }
}
