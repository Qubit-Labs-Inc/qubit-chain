//! The signed payload and snapshot share one metadata representation.
use super::{Address, Amount, Ledger, Metadata, Token, TokenRegistry, SECONDARY_ID};
use crate::{CoreError, Decode, Encode, ADDRESS_LEN};

fn take<T: Decode>(buf: &mut &[u8]) -> Result<T, CoreError> {
    let (value, n) = T::decode(buf)?;
    *buf = &buf[n..];
    Ok(value)
}

fn text(buf: &mut &[u8], max: usize) -> Result<String, CoreError> {
    let len = usize::from(take::<u8>(buf)?);
    if len > max {
        return Err(CoreError::InvalidEncoding);
    }
    let bytes = buf.get(..len).ok_or(CoreError::BufferTooShort)?;
    let value = std::str::from_utf8(bytes).map_err(|_| CoreError::InvalidEncoding)?;
    *buf = &buf[len..];
    Ok(value.to_owned())
}

impl Encode for Metadata {
    fn encode(&self, out: &mut Vec<u8>) {
        for field in [&self.name, &self.symbol] {
            (field.len() as u8).encode(out);
            out.extend_from_slice(field.as_bytes());
        }
        self.decimals.encode(out);
    }
}

impl Decode for Metadata {
    fn decode(mut buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let len = buf.len();
        let metadata = Self {
            name: text(&mut buf, 64)?,
            symbol: text(&mut buf, 12)?,
            decimals: take(&mut buf)?,
        };
        metadata
            .validate()
            .map_err(|_| CoreError::InvalidEncoding)?;
        Ok((metadata, len - buf.len()))
    }
}

impl Encode for TokenRegistry {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.0.len() as u32).encode(out);
        for (id, token) in &self.0 {
            id.encode(out);
            token.creator.0.encode(out);
            token.metadata.encode(out);
            token.ledger.encode(out);
        }
    }
}

impl Decode for TokenRegistry {
    fn decode(mut buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let len = buf.len();
        let count: u32 = take(&mut buf)?;
        let mut registry = Self::default();
        // Never reserve from the untrusted count. Every successful step must
        // consume a full record and IDs cannot be omitted or reordered.
        let mut expected = SECONDARY_ID;
        for _ in 0..count {
            expected = expected.checked_add(1).ok_or(CoreError::InvalidEncoding)?;
            if take::<u32>(&mut buf)? != expected {
                return Err(CoreError::InvalidEncoding);
            }
            let creator = Address(take::<[u8; ADDRESS_LEN]>(&mut buf)?);
            let metadata = take(&mut buf)?;
            let ledger: Ledger<{ Amount::MAX }> = take(&mut buf)?;
            if ledger.minted == 0 || ledger.burned != 0 {
                return Err(CoreError::InvalidEncoding);
            }
            let token = Token {
                creator,
                metadata,
                ledger,
            };
            registry.0.insert(expected, token);
        }
        Ok((registry, len - buf.len()))
    }
}
