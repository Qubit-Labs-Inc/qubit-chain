//! Durable chain snapshot: the canonical, serializable description of a node's
//! chain state at a finalized height.
//!
//! This lives in `qubit-core` (not the storage crate) so that any layer which
//! produces or consumes chain state — consensus emitting a finalized snapshot,
//! storage persisting it, the node resuming from it — depends only on core.
//! Storage remains a pure persistence mechanism (redb tables + atomic commit)
//! operating on this type; it does not own the format.

use crate::codec::{Decode, Encode};
use crate::error::CoreError;
use crate::evidence::EquivocationEvidence;
use crate::state::StateSnapshot;
use crate::transaction::SignedTransaction;

/// On-disk format version. Bump on any breaking change to [`ChainSnapshot`]'s
/// encoding and add a migration path in [`ChainSnapshot::decode`].
const ROTATION_SCHEMA: u32 = 18;
const TOKEN_SCHEMA: u32 = 19;
pub const SCHEMA_VERSION: u32 = if crate::state::REHEARSAL {
    TOKEN_SCHEMA
} else {
    V8_SCHEMA
};
const V8_SCHEMA: u32 = 17;
const V7_SCHEMA: u32 = 16;
const V6_SCHEMA: u32 = 15;
const V5_SCHEMA: u32 = 14;
const V4_SCHEMA: u32 = 13;
const V3_SCHEMA: u32 = 12;
const LEGACY_SCHEMA: u32 = 11;

fn schema(state: &StateSnapshot) -> u32 {
    if state.upgrades.v10.is_some() {
        return TOKEN_SCHEMA;
    }
    if state.upgrades.v9.is_some() {
        ROTATION_SCHEMA
    } else if state.upgrades.v8.is_some() {
        V8_SCHEMA
    } else if state.upgrades.v7.is_some() {
        V7_SCHEMA
    } else if state.upgrades.v6.is_some() {
        V6_SCHEMA
    } else if state.upgrades.v5.is_some() {
        V5_SCHEMA
    } else if state.upgrades.v4.is_some() {
        V4_SCHEMA
    } else if state.protocol.has_governance() {
        V3_SCHEMA
    } else {
        LEGACY_SCHEMA
    }
}

/// Full durable snapshot of a node's chain state at a finalized height.
///
/// Everything needed to resume WITHOUT replaying history or resyncing from
/// peers for data already held locally. Block bodies are stored separately
/// (keyed by height) so they can be served to peers and replayed; this snapshot
/// carries the derived/auxiliary state that is expensive or impossible to
/// reconstruct without full replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainSnapshot {
    /// Keep writing schema 11 until the first v3 block is committed.
    pub schema_version: u32,
    pub finalized_height: u64,
    pub last_finalized_hash: [u8; 32],
    pub state: StateSnapshot,
    /// Equivocation evidence observed but not yet included in a finalized block.
    pub pending_evidence: Vec<EquivocationEvidence>,
    /// Mempool transactions not yet finalized (best-effort resume; also
    /// recoverable via gossip, but persisting avoids silent loss on crash).
    pub mempool: Vec<SignedTransaction>,
}

impl ChainSnapshot {
    /// Construct a snapshot tagged with the current schema version.
    pub fn new(
        finalized_height: u64,
        last_finalized_hash: [u8; 32],
        state: StateSnapshot,
        pending_evidence: Vec<EquivocationEvidence>,
        mempool: Vec<SignedTransaction>,
    ) -> Self {
        Self {
            schema_version: schema(&state),
            finalized_height,
            last_finalized_hash,
            state,
            pending_evidence,
            mempool,
        }
    }

    /// Decode a snapshot, enforcing the schema version before interpreting the
    /// remainder. Unknown versions fail loudly (migration hook) rather than
    /// silently misinterpreting bytes.
    pub fn decode(buf: &[u8]) -> Result<Self, CoreError> {
        let (schema_version, mut off) = u32::decode(buf)?;
        if !matches!(
            schema_version,
            LEGACY_SCHEMA | V3_SCHEMA | V4_SCHEMA | V5_SCHEMA | V6_SCHEMA | V7_SCHEMA | V8_SCHEMA
        ) && !(crate::state::REHEARSAL
            && matches!(schema_version, ROTATION_SCHEMA | TOKEN_SCHEMA))
        {
            return Err(CoreError::UnsupportedSchema {
                found: schema_version,
                supported: SCHEMA_VERSION,
            });
        }
        let (finalized_height, n) = u64::decode(&buf[off..])?;
        off += n;
        let (last_finalized_hash, n) = <[u8; 32]>::decode(&buf[off..])?;
        off += n;
        let (state, n) = StateSnapshot::decode(&buf[off..])?;
        if schema_version != schema(&state) {
            return Err(CoreError::InvalidEncoding);
        }
        off += n;

        let (ev_len, n) = u32::decode(&buf[off..])?;
        off += n;
        let mut pending_evidence = Vec::with_capacity(ev_len as usize);
        for _ in 0..ev_len {
            let (ev, n) = EquivocationEvidence::decode(&buf[off..])?;
            off += n;
            pending_evidence.push(ev);
        }

        let (tx_len, n) = u32::decode(&buf[off..])?;
        off += n;
        let mut mempool = Vec::with_capacity(tx_len as usize);
        for _ in 0..tx_len {
            let (tx, n) = SignedTransaction::decode(&buf[off..])?;
            off += n;
            mempool.push(tx);
        }

        if schema_version == TOKEN_SCHEMA && off != buf.len() {
            return Err(CoreError::InvalidEncoding);
        }

        Ok(ChainSnapshot {
            schema_version,
            finalized_height,
            last_finalized_hash,
            state,
            pending_evidence,
            mempool,
        })
    }
}

impl Encode for ChainSnapshot {
    fn encode(&self, out: &mut Vec<u8>) {
        self.encode_with_accounts(out, &self.state.accounts);
    }
}

impl ChainSnapshot {
    /// Experimental storage companion only. Its empty account list must
    /// be filled from matching rows before attempting to restore state.
    #[cfg(feature = "shadow-accounts")]
    pub fn encode_without_accounts(&self, out: &mut Vec<u8>) {
        self.encode_with_accounts(out, &[]);
    }

    fn encode_with_accounts(
        &self,
        out: &mut Vec<u8>,
        accounts: &[(crate::Address, crate::Account)],
    ) {
        // Version MUST be first so a decoder can branch before touching the rest.
        self.schema_version.encode(out);
        self.finalized_height.encode(out);
        self.last_finalized_hash.encode(out);
        self.state.encode_with_accounts(out, accounts);
        (self.pending_evidence.len() as u32).encode(out);
        for ev in &self.pending_evidence {
            ev.encode(out);
        }
        (self.mempool.len() as u32).encode(out);
        for tx in &self.mempool {
            tx.encode(out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dev_genesis;

    #[test]
    fn snapshot_roundtrip_in_memory() {
        let (state, genesis) = dev_genesis();
        let snap = ChainSnapshot::new(
            0,
            genesis.hash(),
            state.export_snapshot(),
            Vec::new(),
            Vec::new(),
        );
        let mut bytes = Vec::new();
        snap.encode(&mut bytes);
        assert_eq!(ChainSnapshot::decode(&bytes).unwrap(), snap);
    }

    #[test]
    fn unsupported_schema_version_is_rejected() {
        let (state, genesis) = dev_genesis();
        let mut snap = ChainSnapshot::new(
            0,
            genesis.hash(),
            state.export_snapshot(),
            Vec::new(),
            Vec::new(),
        );
        snap.schema_version = 999;
        let mut bytes = Vec::new();
        snap.encode(&mut bytes);
        match ChainSnapshot::decode(&bytes) {
            Err(CoreError::UnsupportedSchema { found: 999, .. }) => {}
            other => panic!("expected UnsupportedSchema, got {other:?}"),
        }
    }
}
