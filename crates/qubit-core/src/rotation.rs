//! Offline validator signer rotation. No network message or state transition
//! accepts these proofs. Version 1 fixes all three keys to ML-DSA-65.

use crate::{CoreError, Decode, Encode};
use qubit_crypto::{DsaPublicKey, DsaSignature, Hash256, DSA_PUBKEY_LEN, DSA_SIG_LEN};

const VERSION: u8 = 1;
const ML_DSA_65: u8 = 1;

/// The verifier supplies this context independently of the proof. A future
/// state transition must derive it from committed state and the epoch rules.
#[derive(Clone)]
pub struct RotationContext {
    pub chain_id: Hash256,
    pub authority: DsaPublicKey,
    pub current: DsaPublicKey,
    pub generation: u64,
    pub effective_height: u64,
}

#[derive(Clone, Copy)]
pub enum Role {
    Authority,
    Incoming,
}

impl RotationContext {
    /// Each operator can sign separately without sharing either secret.
    pub fn signing_bytes(&self, incoming: &DsaPublicKey, role: Role) -> Vec<u8> {
        let mut out = b"qubit/validator-signer-rotation".to_vec();
        VERSION.encode(&mut out);
        ML_DSA_65.encode(&mut out);
        out.push(match role {
            Role::Authority => 1,
            Role::Incoming => 2,
        });
        self.chain_id.encode(&mut out);
        self.authority.0.encode(&mut out);
        self.current.0.encode(&mut out);
        self.generation.encode(&mut out);
        self.effective_height.encode(&mut out);
        incoming.0.encode(&mut out);
        out
    }
}

/// Only the proposed key and signatures travel between operators. The
/// context must be agreed independently, including the target height.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RotationProof {
    pub incoming: DsaPublicKey,
    pub authorization: DsaSignature,
    pub possession: DsaSignature,
}

impl RotationProof {
    pub const LEN: usize = 2 + DSA_PUBKEY_LEN + 2 * DSA_SIG_LEN;
    /// Checks signatures only. The caller still owns scheduling, uniqueness
    /// across validators and consuming the generation exactly once.
    pub fn verify(&self, ctx: &RotationContext) -> Result<(), CoreError> {
        if ctx.effective_height == 0
            || ctx.generation == u64::MAX
            || self.incoming == ctx.current
            || self.incoming == ctx.authority
        {
            return Err(CoreError::InvalidEncoding);
        }
        if !ctx.authority.verify(
            &ctx.signing_bytes(&self.incoming, Role::Authority),
            &self.authorization,
        ) || !self.incoming.verify(
            &ctx.signing_bytes(&self.incoming, Role::Incoming),
            &self.possession,
        ) {
            return Err(CoreError::InvalidSignature);
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![VERSION, ML_DSA_65];
        self.incoming.0.encode(&mut out);
        self.authorization.0.encode(&mut out);
        self.possession.0.encode(&mut out);
        out
    }

    /// Require exactly one complete proof. Unknown suites need their own
    /// decoder and signing domain before operators can use them.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CoreError> {
        if bytes.len() != Self::LEN || bytes[..2] != [VERSION, ML_DSA_65] {
            return Err(CoreError::InvalidEncoding);
        }
        let (key, n) = Decode::decode(&bytes[2..])?;
        let (authorization, m) = Decode::decode(&bytes[2 + n..])?;
        let (possession, _) = Decode::decode(&bytes[2 + n + m..])?;
        Ok(Self {
            incoming: DsaPublicKey(key),
            authorization: DsaSignature(authorization),
            possession: DsaSignature(possession),
        })
    }
}
