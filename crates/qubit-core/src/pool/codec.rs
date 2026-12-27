//! Standalone encoding for review and replay tests. No chain snapshot
//! currently includes this section.
use super::{product, Pair, Pool, LOCKED};
use crate::{Address, Amount, CoreError, Decode, Encode, ADDRESS_LEN};

impl Encode for Pool {
    fn encode(&self, out: &mut Vec<u8>) {
        self.reserves.native.encode(out);
        self.reserves.secondary.encode(out);
        self.total.encode(out);
        (self.shares.len() as u64).encode(out);
        for (owner, shares) in &self.shares {
            owner.0.encode(out);
            shares.encode(out);
        }
    }
}

impl Decode for Pool {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        use CoreError::InvalidEncoding;
        let (native, mut off) = Amount::decode(buf)?;
        let (secondary, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (total, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (count, n) = u64::decode(&buf[off..])?;
        off += n;
        if total == 0 {
            if native != 0 || secondary != 0 || count != 0 {
                return Err(InvalidEncoding);
            }
            return Ok((Self::default(), off));
        }
        // Issuance rounds down, deposits round up, and payouts round down.
        // Consequently every share remains backed by the geometric mean.
        if total < LOCKED || product(native, secondary) < product(total, total) {
            return Err(InvalidEncoding);
        }
        const ROW: usize = ADDRESS_LEN + std::mem::size_of::<Amount>();
        if count > ((buf.len() - off) / ROW) as u64 {
            return Err(CoreError::BufferTooShort);
        }
        let mut pool = Self {
            reserves: Pair { native, secondary },
            total,
            ..Default::default()
        };
        let mut sum = LOCKED;
        for _ in 0..count {
            let (bytes, n) = <[u8; ADDRESS_LEN]>::decode(&buf[off..])?;
            off += n;
            let owner = Address(bytes);
            let (shares, n) = Amount::decode(&buf[off..])?;
            off += n;
            if shares == 0
                || pool
                    .shares
                    .last_key_value()
                    .is_some_and(|(&last, _)| last >= owner)
            {
                return Err(InvalidEncoding);
            }
            sum = sum.checked_add(shares).ok_or(InvalidEncoding)?;
            pool.shares.insert(owner, shares);
        }
        if sum != total {
            return Err(InvalidEncoding);
        }
        Ok((pool, off))
    }
}
