use crate::account::Address;
use crate::account::Amount;
use crate::codec::{Decode, Encode};
use crate::rotation::RotationProof;
use crate::CoreError;

/// Separates transaction signatures from every other signed message type.
/// Bumped to v2 when transactions became a tagged format and to v3 when they
/// gained fees: a signature over an older layout can never be mistaken for a
/// newer one.
const TX_SIGNING_DOMAIN: &[u8] = b"qubit-tx/v3";

const TAG_TRANSFER: u8 = 0;
const TAG_BOND: u8 = 1;
const TAG_BEGIN_UNBOND: u8 = 2;
const TAG_UNJAIL: u8 = 3;
const TAG_PROPOSE: u8 = 4;
const TAG_READY: u8 = 5;
const TAG_WITHDRAW: u8 = 6;
const TAG_NAME: u8 = 7;
const TAG_ROTATE: u8 = 32;
const TAG_ASSET_TRANSFER: u8 = 8;
const TAG_POOL: u8 = 9;
#[cfg(test)]
const TAG_CREATE: u8 = 10;

/// What a transaction does. The kind is part of the signed bytes, so a
/// signature for one kind can never be replayed as another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TxBody {
    #[cfg(test)]
    CreateAsset {
        metadata: crate::state::TokenMetadata,
        supply: Amount,
    },
    RotateSigner {
        first: u64,
        proof: Box<RotationProof>,
    },
    Pool(crate::pool::Action),
    AssetTransfer {
        asset_id: u32,
        recipient: Address,
        value: Amount,
    },
    SetValidatorName {
        name: crate::state::metadata::ValidatorName,
    },
    /// Move coins between accounts.
    Transfer {
        recipient: Address,
        value: Amount,
    },
    /// Lock `amount` from the sender's balance as validator stake. The sender's
    /// signing key becomes the validator's identity; `kem_key` is the key peers
    /// use to open an encrypted connection to it.
    Bond {
        kem_key: [u8; qubit_crypto::KEM_PUBKEY_LEN],
        amount: Amount,
    },
    /// Start withdrawing `amount` of the sender's stake. Coins stay locked and
    /// slashable until the unbonding period ends.
    BeginUnbond {
        amount: Amount,
    },
    /// Ask to rejoin after a downtime jail has run out.
    Unjail,
    /// Commit to the exact release manifest and intended first block.
    ProposeUpgrade {
        version: u32,
        release: [u8; 32],
        first: u64,
    },
    /// Bind the signal to the signed proposal, including its nonce and chain.
    UpgradeReady {
        proposal: [u8; 32],
    },
    WithdrawReadiness {
        proposal: [u8; 32],
    },
}

impl TxBody {
    /// True for the kinds that touch the validator registry. These only exist
    /// from protocol version 2 on.
    pub fn is_staking(&self) -> bool {
        matches!(
            self,
            Self::RotateSigner { .. } | Self::Bond { .. } | Self::BeginUnbond { .. } | Self::Unjail
        )
    }
}

impl Encode for TxBody {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            #[cfg(test)]
            Self::CreateAsset { metadata, supply } => {
                TAG_CREATE.encode(out);
                metadata.encode(out);
                supply.encode(out);
            }
            Self::Pool(op) => {
                TAG_POOL.encode(out);
                op.encode(out);
            }
            TxBody::Transfer { recipient, value } => {
                TAG_TRANSFER.encode(out);
                recipient.0.encode(out);
                value.encode(out);
            }
            TxBody::Bond { kem_key, amount } => {
                TAG_BOND.encode(out);
                kem_key.encode(out);
                amount.encode(out);
            }
            TxBody::BeginUnbond { amount } => {
                TAG_BEGIN_UNBOND.encode(out);
                amount.encode(out);
            }
            TxBody::Unjail => TAG_UNJAIL.encode(out),
            Self::ProposeUpgrade {
                version,
                release,
                first,
            } => {
                TAG_PROPOSE.encode(out);
                version.encode(out);
                release.encode(out);
                first.encode(out);
            }
            Self::UpgradeReady { proposal } => {
                TAG_READY.encode(out);
                proposal.encode(out);
            }
            Self::AssetTransfer {
                asset_id,
                recipient,
                value,
            } => {
                TAG_ASSET_TRANSFER.encode(out);
                asset_id.encode(out);
                recipient.0.encode(out);
                value.encode(out);
            }
            Self::RotateSigner { first, proof } => {
                TAG_ROTATE.encode(out);
                first.encode(out);
                out.extend_from_slice(&proof.to_bytes());
            }
            Self::SetValidatorName { name } => {
                TAG_NAME.encode(out);
                name.encode(out);
            }
            Self::WithdrawReadiness { proposal } => {
                TAG_WITHDRAW.encode(out);
                proposal.encode(out);
            }
        }
    }
}

impl Decode for TxBody {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (tag, mut off) = u8::decode(buf)?;
        let body = match tag {
            #[cfg(test)]
            TAG_CREATE => {
                let (metadata, n) = crate::state::TokenMetadata::decode(&buf[off..])?;
                off += n;
                let (supply, n) = Amount::decode(&buf[off..])?;
                off += n;
                Self::CreateAsset { metadata, supply }
            }
            TAG_POOL => {
                let (op, n) = crate::pool::Action::decode(&buf[off..])?;
                off += n;
                Self::Pool(op)
            }
            TAG_TRANSFER => {
                let (recipient, n) = <[u8; 32]>::decode(&buf[off..])?;
                off += n;
                let (value, n) = Amount::decode(&buf[off..])?;
                off += n;
                TxBody::Transfer {
                    recipient: Address(recipient),
                    value,
                }
            }
            TAG_BOND => {
                let (kem_key, n) = <[u8; qubit_crypto::KEM_PUBKEY_LEN]>::decode(&buf[off..])?;
                off += n;
                let (amount, n) = Amount::decode(&buf[off..])?;
                off += n;
                TxBody::Bond { kem_key, amount }
            }
            TAG_BEGIN_UNBOND => {
                let (amount, n) = Amount::decode(&buf[off..])?;
                off += n;
                TxBody::BeginUnbond { amount }
            }
            TAG_UNJAIL => TxBody::Unjail,
            TAG_PROPOSE => {
                let (version, n) = u32::decode(&buf[off..])?;
                off += n;
                let (release, n) = <[u8; 32]>::decode(&buf[off..])?;
                off += n;
                let (first, n) = u64::decode(&buf[off..])?;
                off += n;
                Self::ProposeUpgrade {
                    version,
                    release,
                    first,
                }
            }
            TAG_ASSET_TRANSFER => {
                let (asset_id, n) = u32::decode(&buf[off..])?;
                off += n;
                let (addr, n) = <[u8; 32]>::decode(&buf[off..])?;
                off += n;
                let (value, n) = Amount::decode(&buf[off..])?;
                off += n;
                Self::AssetTransfer {
                    asset_id,
                    recipient: Address(addr),
                    value,
                }
            }
            TAG_ROTATE => {
                let (first, n) = u64::decode(&buf[off..])?;
                off += n;
                let raw = buf
                    .get(off..off + RotationProof::LEN)
                    .ok_or(CoreError::BufferTooShort)?;
                let proof = Box::new(RotationProof::from_bytes(raw)?);
                off += RotationProof::LEN;
                Self::RotateSigner { first, proof }
            }
            TAG_NAME => {
                let (name, n) = crate::state::metadata::ValidatorName::decode(&buf[off..])?;
                off += n;
                Self::SetValidatorName { name }
            }
            TAG_READY | TAG_WITHDRAW => {
                let (proposal, n) = <[u8; 32]>::decode(&buf[off..])?;
                off += n;
                if tag == TAG_READY {
                    Self::UpgradeReady { proposal }
                } else {
                    Self::WithdrawReadiness { proposal }
                }
            }
            // An unknown kind is refused outright rather than skipped: a node
            // that guessed at it could disagree with its peers about the block.
            _ => return Err(CoreError::InvalidEncoding),
        };
        Ok((body, off))
    }
}

/// Unsigned transaction: who sends it, in what order, and what it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Transaction {
    pub sender: [u8; qubit_crypto::DSA_PUBKEY_LEN],
    pub nonce: u64,
    /// The most the sender will pay in fees for this transaction. It must
    /// cover the base fee in force when the block is built.
    pub fee_cap: Amount,
    /// Offered to the block's proposer on top of the base fee, trimmed so the
    /// two together never pass `fee_cap`.
    pub tip: Amount,
    pub body: TxBody,
}

impl Transaction {
    /// The common case, kept short because most callers and tests only transfer.
    pub fn transfer(
        sender: [u8; qubit_crypto::DSA_PUBKEY_LEN],
        recipient: Address,
        value: Amount,
        nonce: u64,
    ) -> Self {
        Transaction {
            sender,
            nonce,
            fee_cap: 0,
            tip: 0,
            body: TxBody::Transfer { recipient, value },
        }
    }

    /// Fixed native debit. Pool settlement computes its variable debit after fees.
    pub fn debit(&self) -> Amount {
        match &self.body {
            #[cfg(test)]
            TxBody::CreateAsset { .. } => 0,
            TxBody::Transfer { value, .. } => *value,
            TxBody::Bond { amount, .. } => *amount,
            TxBody::BeginUnbond { .. }
            | TxBody::Unjail
            | TxBody::ProposeUpgrade { .. }
            | TxBody::UpgradeReady { .. }
            | TxBody::Pool(_)
            | TxBody::AssetTransfer { .. }
            | TxBody::RotateSigner { .. }
            | TxBody::SetValidatorName { .. }
            | TxBody::WithdrawReadiness { .. } => 0,
        }
    }

    /// Bytes a sender signs. The domain tag and chain id are part of them so a
    /// signature made for one network is worthless on another, and cannot be
    /// confused with a signature over any other kind of message.
    pub fn signing_bytes(&self, chain_id: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(TX_SIGNING_DOMAIN);
        out.extend_from_slice(chain_id);
        self.encode(&mut out);
        out
    }
}

impl Encode for Transaction {
    fn encode(&self, out: &mut Vec<u8>) {
        self.sender.encode(out);
        self.nonce.encode(out);
        self.fee_cap.encode(out);
        self.tip.encode(out);
        self.body.encode(out);
    }
}

impl Decode for Transaction {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (sender, mut off) = <[u8; qubit_crypto::DSA_PUBKEY_LEN]>::decode(buf)?;
        let (nonce, n) = u64::decode(&buf[off..])?;
        off += n;
        let (fee_cap, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (tip, n) = Amount::decode(&buf[off..])?;
        off += n;
        let (body, n) = TxBody::decode(&buf[off..])?;
        off += n;
        Ok((
            Transaction {
                sender,
                nonce,
                fee_cap,
                tip,
                body,
            },
            off,
        ))
    }
}

/// Transaction with ML-DSA signature attached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedTransaction {
    pub tx: Transaction,
    pub signature: [u8; qubit_crypto::DSA_SIG_LEN],
}

impl SignedTransaction {
    pub fn hash(&self) -> [u8; 32] {
        let mut buf = Vec::new();
        self.encode(&mut buf);
        qubit_crypto::hash256(&buf)
    }

    pub fn verify(&self, chain_id: &[u8; 32]) -> bool {
        let pk = qubit_crypto::DsaPublicKey::from_bytes(self.tx.sender);
        let sig = qubit_crypto::DsaSignature(self.signature);
        pk.verify(&self.tx.signing_bytes(chain_id), &sig)
    }
}

impl Encode for SignedTransaction {
    fn encode(&self, out: &mut Vec<u8>) {
        self.tx.encode(out);
        self.signature.encode(out);
    }
}

impl Decode for SignedTransaction {
    fn decode(buf: &[u8]) -> Result<(Self, usize), CoreError> {
        let (tx, mut off) = Transaction::decode(buf)?;
        let (signature, n) = <[u8; qubit_crypto::DSA_SIG_LEN]>::decode(&buf[off..])?;
        off += n;
        Ok((SignedTransaction { tx, signature }, off))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use qubit_crypto::DsaKeypair;

    fn sign(kp: &DsaKeypair, tx: Transaction, chain_id: &[u8; 32]) -> SignedTransaction {
        let sig = kp.sign(&tx.signing_bytes(chain_id));
        SignedTransaction {
            tx,
            signature: sig.0,
        }
    }

    fn every_kind(sender: [u8; qubit_crypto::DSA_PUBKEY_LEN]) -> Vec<Transaction> {
        let bodies = [
            TxBody::Transfer {
                recipient: Address([1u8; 32]),
                value: 100,
            },
            TxBody::Bond {
                kem_key: [7u8; qubit_crypto::KEM_PUBKEY_LEN],
                amount: 5_000,
            },
            TxBody::BeginUnbond { amount: 40 },
            TxBody::Unjail,
            TxBody::ProposeUpgrade {
                version: 4,
                release: [7; 32],
                first: 3001,
            },
            TxBody::UpgradeReady { proposal: [8; 32] },
            TxBody::WithdrawReadiness { proposal: [8; 32] },
            TxBody::SetValidatorName {
                name: crate::state::metadata::ValidatorName::parse("Vicky_Pulsican").unwrap(),
            },
            TxBody::AssetTransfer {
                asset_id: 1,
                recipient: Address([3; 32]),
                value: 42,
            },
        ];
        bodies
            .into_iter()
            .map(|body| Transaction {
                sender,
                nonce: 3,
                fee_cap: 50,
                tip: 5,
                body,
            })
            .collect()
    }

    #[test]
    fn signed_tx_roundtrip_and_verify() {
        let kp = DsaKeypair::generate();
        let tx = Transaction::transfer(kp.public.0, Address([1u8; 32]), 100, 0);
        let chain_id = [9u8; 32];
        let signed = sign(&kp, tx, &chain_id);
        assert!(signed.verify(&chain_id));
        assert!(
            !signed.verify(&[8u8; 32]),
            "a signature for one chain must not verify on another"
        );

        let mut bytes = Vec::new();
        signed.encode(&mut bytes);
        let (decoded, _) = SignedTransaction::decode(&bytes).unwrap();
        assert_eq!(decoded, signed);
    }

    #[test]
    fn every_kind_round_trips_and_verifies() {
        let kp = DsaKeypair::generate();
        let chain_id = [9u8; 32];
        for tx in every_kind(kp.public.0) {
            let signed = sign(&kp, tx, &chain_id);
            assert!(signed.verify(&chain_id));
            let mut bytes = Vec::new();
            signed.encode(&mut bytes);
            let (decoded, used) = SignedTransaction::decode(&bytes).unwrap();
            assert_eq!(
                used,
                bytes.len(),
                "decoding must consume the whole encoding"
            );
            assert_eq!(decoded, signed);
        }
    }

    #[test]
    fn a_signature_for_one_kind_does_not_verify_as_another() {
        let kp = DsaKeypair::generate();
        let chain_id = [9u8; 32];
        let kinds = every_kind(kp.public.0);
        let signed = sign(&kp, kinds[2].clone(), &chain_id);
        // Same sender, nonce and signature, different kind.
        let swapped = SignedTransaction {
            tx: kinds[3].clone(),
            signature: signed.signature,
        };
        assert!(!swapped.verify(&chain_id));
    }

    #[test]
    fn an_unknown_kind_is_refused() {
        let kp = DsaKeypair::generate();
        let tx = Transaction::transfer(kp.public.0, Address([1u8; 32]), 1, 0);
        let mut bytes = Vec::new();
        tx.encode(&mut bytes);
        // The kind tag sits right after the sender key and the nonce.
        let tag_at = qubit_crypto::DSA_PUBKEY_LEN + 8 + 16 + 16;
        assert_eq!(bytes[tag_at], TAG_TRANSFER);
        bytes[tag_at] = 200;
        assert!(Transaction::decode(&bytes).is_err());
    }

    #[test]
    fn a_truncated_staking_body_is_refused() {
        let kp = DsaKeypair::generate();
        let tx = every_kind(kp.public.0).remove(1);
        let mut bytes = Vec::new();
        tx.encode(&mut bytes);
        bytes.truncate(bytes.len() - 1);
        assert!(Transaction::decode(&bytes).is_err());
    }

    #[test]
    fn only_registry_changes_are_staking() {
        let kp = DsaKeypair::generate();
        let flags: Vec<bool> = every_kind(kp.public.0)
            .iter()
            .map(|t| t.body.is_staking())
            .collect();
        assert_eq!(
            flags,
            vec![false, true, true, true, false, false, false, false, false]
        );
    }

    #[test]
    fn only_transfers_and_bonds_take_coins_from_the_balance() {
        let kp = DsaKeypair::generate();
        let debits: Vec<Amount> = every_kind(kp.public.0).iter().map(|t| t.debit()).collect();
        assert_eq!(debits, vec![100, 5_000, 0, 0, 0, 0, 0, 0, 0]);
    }
}
