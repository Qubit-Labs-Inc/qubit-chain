//! Metadata belongs to the signing address, never the validator's rotating seat.
use super::{upgrades::V5, Address, BTreeMap, CoreError, Encode, StateMachine, TxContext};
use crate::{registry::ValidatorKey, Decode};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatorName(String);

impl ValidatorName {
    pub fn parse(value: &str) -> Result<Self, CoreError> {
        if !(3..=32).contains(&value.len())
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        {
            return Err(CoreError::InvalidValidatorName);
        }
        Ok(Self(value.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Encode for ValidatorName {
    fn encode(&self, out: &mut Vec<u8>) {
        (self.0.len() as u8).encode(out);
        out.extend_from_slice(self.0.as_bytes());
    }
}
impl Decode for ValidatorName {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (len, _) = u8::decode(buf)?;
        let end = 1 + usize::from(len);
        let value = std::str::from_utf8(buf.get(1..end).ok_or(CoreError::BufferTooShort)?)
            .map_err(|_| CoreError::InvalidValidatorName)?;
        Ok((Self::parse(value)?, end))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Metadata {
    pub(super) timestamp: u64,
    pub(super) names: BTreeMap<Address, ValidatorName>,
}

// The public chain did not exist before 2026. Reject legacy height placeholders.
const MIN_TIME: u64 = 1_767_225_600_000;
const MAX_TIME: u64 = 253_402_300_799_999;

impl Metadata {
    pub(super) fn record_time(&mut self, timestamp: u64) -> Result<(), CoreError> {
        if !(MIN_TIME..=MAX_TIME).contains(&timestamp) || timestamp <= self.timestamp {
            return Err(CoreError::InvalidTimestamp);
        }
        self.timestamp = timestamp;
        Ok(())
    }
}

impl Encode for Metadata {
    fn encode(&self, out: &mut Vec<u8>) {
        self.timestamp.encode(out);
        (self.names.len() as u32).encode(out);
        for (addr, name) in &self.names {
            addr.0.encode(out);
            name.encode(out);
        }
    }
}
impl Decode for Metadata {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (timestamp, mut off) = u64::decode(buf)?;
        let mut data = Self::default();
        data.record_time(timestamp)?;
        let (count, n) = u32::decode(&buf[off..])?;
        off += n;
        for _ in 0..count {
            let (raw, n) = <[u8; 32]>::decode(&buf[off..])?;
            off += n;
            let addr = Address(raw);
            if data
                .names
                .last_key_value()
                .is_some_and(|(last, _)| *last >= addr)
            {
                return Err(CoreError::InvalidEncoding);
            }
            let (name, n) = ValidatorName::decode(&buf[off..])?;
            off += n;
            data.names.insert(addr, name);
        }
        Ok((data, off))
    }
}

impl StateMachine {
    pub fn last_timestamp_ms(&self) -> u64 {
        self.metadata.timestamp
    }
    pub fn validator_name(&self, key: &ValidatorKey) -> Option<&str> {
        self.metadata
            .names
            .get(&Address::from_public_key(key))
            .map(ValidatorName::as_str)
    }
    pub(super) fn check_name(
        &self,
        key: &ValidatorKey,
        name: &ValidatorName,
        ctx: TxContext,
    ) -> Result<(), CoreError> {
        if ctx.protocol_version < V5
            || self.protocol_version_at(ctx.height) != ctx.protocol_version
            || self
                .registry
                .get(key)
                .is_none_or(|e| e.banned || e.bonded == 0)
            || self.validator_name(key) == Some(name.as_str())
        {
            return Err(CoreError::InvalidValidatorName);
        }
        Ok(())
    }
}
