use super::{Address, Amount, TokenRegistry, SECONDARY_ID};
use crate::state::{upgrades, StateMachine, TxContext};
use crate::{CoreError, SignedTransaction, TxBody};

impl StateMachine {
    // Only reached after the ordinary signed envelope, fee and nonce checks.
    pub(in crate::state) fn check_issued(
        &self,
        signed: &SignedTransaction,
        ctx: TxContext,
        sender: Address,
        tip: Amount,
    ) -> Result<bool, CoreError> {
        match &signed.tx.body {
            TxBody::CreateAsset { metadata, supply } => {
                self.issued
                    .check_creation(metadata, *supply)
                    .map_err(|_| CoreError::InvalidAssetTransfer)?;
            }
            TxBody::AssetTransfer {
                asset_id, value, ..
            } if *asset_id > SECONDARY_ID => {
                if *value == 0 || self.issued.balance(*asset_id, sender).unwrap_or(0) < *value {
                    return Err(CoreError::InvalidAssetTransfer);
                }
            }
            _ => return Ok(false),
        }
        if !Self::rotation_fixture(&self.chain_id)
            || self.upgrades.v10.is_none()
            || ctx.protocol_version != upgrades::V10
            || self.protocol_version_at(ctx.height) != ctx.protocol_version
            || !self.supports_height(ctx.height)
        {
            return Err(CoreError::InvalidAssetTransfer);
        }
        // The final fee credit must not fail after the token mutation.
        if let Some(proposer) = ctx.proposer.filter(|p| *p != sender) {
            self.accounts
                .get(&proposer)
                .map_or(0, |a| a.balance)
                .checked_add(tip)
                .ok_or(CoreError::Overflow)?;
        }
        Ok(true)
    }
}

impl TokenRegistry {
    pub(in crate::state) fn balance(&self, id: u32, owner: Address) -> Option<Amount> {
        self.0.get(&id).map(|token| token.ledger.balance(owner))
    }

    pub(in crate::state) fn supply(&self, id: u32) -> Option<Amount> {
        self.0.get(&id).map(|token| token.ledger.supply())
    }

    pub(in crate::state) fn apply(
        &mut self,
        sender: Address,
        body: &TxBody,
    ) -> Result<(), CoreError> {
        match body {
            TxBody::CreateAsset { metadata, supply } => {
                self.create(sender, metadata.clone(), *supply).map(|_| ())
            }
            TxBody::AssetTransfer {
                asset_id,
                recipient,
                value,
            } => self.transfer(*asset_id, sender, *recipient, *value),
            _ => return Err(CoreError::InvalidAssetTransfer),
        }
        .map_err(|_| CoreError::InvalidAssetTransfer)
    }
}
