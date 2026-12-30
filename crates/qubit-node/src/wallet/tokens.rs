use super::{rpc, submit, Address, Flags, Transaction, TxBody};
use qubit_core::state::{token_network, upgrades, TokenMetadata};

pub(super) fn submit_asset(command: &str, flags: &Flags) -> Result<(), String> {
    let body = parse(command, flags)?;
    submit(flags, |sender, nonce| Transaction {
        sender,
        nonce,
        fee_cap: 0,
        tip: 0,
        body,
    })
}

fn parse(command: &str, flags: &Flags) -> Result<TxBody, String> {
    let create = command == "create-asset";
    for key in flags.0.keys() {
        let allowed = match key.as_str() {
            "rpc" | "key-file" | "dev-validator" | "seed" | "fee-cap" | "tip" => true,
            "name" | "symbol" | "decimals" | "supply" => create,
            "asset-id" | "to" | "value" => !create,
            _ => false,
        };
        if !allowed {
            return Err(format!("unexpected --{key} for {command}"));
        }
    }
    if create {
        let decimals = flags
            .need("decimals")?
            .parse()
            .map_err(|_| "invalid decimals")?;
        let metadata = TokenMetadata::new(flags.need("name")?, flags.need("symbol")?, decimals)?;
        let supply = flags.amount("supply")?;
        if supply == 0 {
            return Err("supply must be positive in base units".into());
        }
        Ok(TxBody::CreateAsset { metadata, supply })
    } else {
        let asset_id = flags
            .need("asset-id")?
            .parse()
            .map_err(|_| "invalid asset ID")?;
        let value = flags.amount("value")?;
        if asset_id == 0 || value == 0 {
            return Err("asset ID and value must be positive".into());
        }
        let recipient = Address::from_hex(flags.need("to")?).map_err(|_| "invalid address")?;
        Ok(TxBody::AssetTransfer {
            asset_id,
            recipient,
            value,
        })
    }
}

pub(super) fn check_network(body: &TxBody, info: &rpc::ChainInfo) -> Result<(), String> {
    match body {
        TxBody::AssetTransfer { asset_id: 1, .. } => {
            if info.protocol_version < upgrades::V6 {
                return Err("asset transfers require protocol v6".into());
            }
        }
        TxBody::CreateAsset { .. } | TxBody::AssetTransfer { .. } => {
            if !token_network(&info.chain_id, info.protocol_version) {
                return Err("user-issued tokens are unavailable on this network or build".into());
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create(symbol: &str, decimals: &str, supply: &str) -> Result<TxBody, String> {
        let args = [
            "--name",
            "Example",
            "--symbol",
            symbol,
            "--decimals",
            decimals,
            "--supply",
            supply,
        ];
        let args = args.map(String::from);
        parse("create-asset", &Flags::parse(&args)?)
    }

    #[test]
    fn strict_units_and_unsupported_network() {
        assert!(create("QBT", "0", "1").is_err());
        assert!(create("EX", "19", "1").is_err());
        assert!(create("EX", "0", "0").is_err());
        assert!(create("EX", "2", "1.5").is_err());
        let body = create("EX", "18", &u128::MAX.to_string()).unwrap();
        let mut info = rpc::ChainInfo {
            chain_id: [0; 32],
            protocol_version: upgrades::V10,
            min_bond: 0,
            base_fee: 0,
        };
        assert!(check_network(&body, &info).is_err());
        info.chain_id = [0xad; 32];
        info.protocol_version = upgrades::V9;
        assert!(check_network(&body, &info).is_err());
    }
}
