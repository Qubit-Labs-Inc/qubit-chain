//! Wallet subcommands: address, balance, transfers, and staking.
//!
//! Every command that signs asks the node for the network's chain id first, so
//! a signature made here is only ever valid on the network it was made for.

pub mod rotation;

use std::collections::HashMap;
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;

use qubit_core::account::Address;
use qubit_core::transaction::{SignedTransaction, Transaction, TxBody};
use qubit_core::{dev_keypair, Amount, ValidatorKeyMaterial};
use qubit_crypto::{DsaKeypair, KEM_PUBKEY_LEN};

use qubit_node::rpc::{self, StakeStatus};

const USAGE: &str = "usage: qubit-node wallet <address|balance|send|send-asset|add-liquidity|remove-liquidity|swap|bond|unbond|unjail|stake|set-name|propose-upgrade|ready|withdraw-readiness> ...";

/// Who signs. A dev account is only a signing key. A validator's key file or a
/// dev validator also carries the transport key a Bond must register.
struct Signer {
    dsa: DsaKeypair,
    kem_key: Option<[u8; KEM_PUBKEY_LEN]>,
}

impl Signer {
    fn address(&self) -> Address {
        Address::from_public_key(&self.dsa.public.0)
    }
}

pub fn run_wallet() -> Result<(), String> {
    rpc::wait_as_a_command();
    let args: Vec<String> = env::args().collect();
    let command = args.get(2).ok_or(USAGE)?;
    let flags = Flags::parse(&args[3..])?;
    if flags.get("asset-id").is_some() && command != "send-asset" {
        return Err("--asset-id requires send-asset".into());
    }
    match command.as_str() {
        "add-liquidity" | "remove-liquidity" | "swap" => {
            let action = pool_action(command, &flags)?;
            submit(&flags, |sender, nonce| Transaction {
                sender,
                nonce,
                fee_cap: 0,
                tip: 0,
                body: TxBody::Pool(action),
            })
        }
        "send-asset" => {
            let asset_id = flags
                .need("asset-id")?
                .parse::<u32>()
                .map_err(|_| "invalid --asset-id")?;
            let recipient =
                Address::from_hex(flags.need("to")?).map_err(|_| "invalid --to hex address")?;
            let value = flags.amount("value")?;
            if asset_id != 1 || value == 0 {
                return Err("expected asset ID 1 and a positive value".into());
            }
            submit(&flags, |sender, nonce| Transaction {
                sender,
                nonce,
                fee_cap: 0,
                tip: 0,
                body: TxBody::AssetTransfer {
                    asset_id,
                    recipient,
                    value,
                },
            })
        }
        "address" => wallet_address(&flags),
        "balance" => wallet_balance(&flags),
        "send" => wallet_send(&flags),
        "bond" => wallet_bond(&flags),
        "unbond" => wallet_unbond(&flags),
        "unjail" => wallet_unjail(&flags),
        "stake" => wallet_stake(&flags),
        "set-name" | "propose-upgrade" | "ready" | "withdraw-readiness" => {
            wallet_validator_action(command, &flags)
        }
        other => Err(format!("unknown wallet subcommand: {other}")),
    }
}

/// `--name value` pairs. Repeats and stray words are errors, so a mistyped
/// command cannot quietly sign something other than what was asked.
struct Flags(HashMap<String, String>);

impl Flags {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut map = HashMap::new();
        let mut i = 0;
        while i < args.len() {
            let name = args[i]
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument: {}", args[i]))?;
            let value = args
                .get(i + 1)
                .ok_or_else(|| format!("missing --{name} value"))?;
            if map.insert(name.to_string(), value.clone()).is_some() {
                return Err(format!("--{name} given twice"));
            }
            i += 2;
        }
        Ok(Flags(map))
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn need(&self, name: &str) -> Result<&str, String> {
        self.get(name).ok_or_else(|| format!("missing --{name}"))
    }

    fn rpc(&self) -> Result<SocketAddr, String> {
        SocketAddr::from_str(self.need("rpc")?).map_err(|e| format!("invalid --rpc: {e}"))
    }

    fn amount(&self, name: &str) -> Result<Amount, String> {
        self.need(name)?
            .parse()
            .map_err(|_| format!("invalid --{name}: whole base units, no decimals"))
    }

    /// The fee cap and tip to put on a transaction. From version 2 every
    /// transaction pays the base fee. Unless `--fee-cap` says otherwise the
    /// cap is twice the base fee now, which leaves room for it to rise over
    /// several full blocks before the transaction lands; the tip defaults to
    /// nothing. Before version 2 there are no fees, so both are zero.
    fn fees(&self, info: &rpc::ChainInfo) -> Result<(Amount, Amount), String> {
        if info.protocol_version < qubit_core::protocol::STAKING_VERSION {
            return Ok((0, 0));
        }
        let tip = if self.get("tip").is_some() {
            self.amount("tip")?
        } else {
            0
        };
        let cap = if self.get("fee-cap").is_some() {
            self.amount("fee-cap")?
        } else {
            info.base_fee
                .checked_mul(2)
                .and_then(|c| c.checked_add(tip))
                .ok_or("fee overflows")?
        };
        Ok((cap, tip))
    }

    /// Exactly one of `--seed` (dev account), `--dev-validator` (dev validator
    /// key) or `--key-file` (a validator's key file).
    fn signer(&self) -> Result<Signer, String> {
        let chosen = ["seed", "dev-validator", "key-file"]
            .iter()
            .filter(|n| self.get(n).is_some())
            .count();
        if chosen != 1 {
            return Err("give exactly one of --seed, --dev-validator, --key-file".into());
        }
        if let Some(raw) = self.get("seed") {
            let seed: u8 = raw.parse().map_err(|_| "invalid --seed")?;
            return Ok(Signer {
                dsa: dev_keypair(seed),
                kem_key: None,
            });
        }
        let material = if let Some(raw) = self.get("dev-validator") {
            let id: u8 = raw.parse().map_err(|_| "invalid --dev-validator")?;
            ValidatorKeyMaterial::dev_derived(id)
        } else {
            let path = PathBuf::from(self.need("key-file")?);
            ValidatorKeyMaterial::load(&path)
                .map_err(|e| format!("key file {}: {e:?}", path.display()))?
        };
        Ok(Signer {
            kem_key: Some(material.kem.public.0),
            dsa: material.dsa,
        })
    }
}

fn wallet_address(flags: &Flags) -> Result<(), String> {
    println!("{}", flags.signer()?.address().to_hex());
    Ok(())
}

fn wallet_balance(flags: &Flags) -> Result<(), String> {
    let balance = rpc::rpc_get_balance(flags.rpc()?, flags.signer()?.address())?;
    println!("{balance}");
    Ok(())
}

fn pool_action(command: &str, flags: &Flags) -> Result<qubit_core::pool::Action, String> {
    use qubit_core::pool::{Action, Input, Pair};
    let positive = |key: &str| {
        let amount = flags.amount(key)?;
        if amount == 0 {
            return Err(format!("--{key} must be positive"));
        }
        Ok(amount)
    };
    Ok(match command {
        "add-liquidity" => Action::Deposit {
            limits: Pair {
                native: positive("max-native")?,
                secondary: positive("max-secondary")?,
            },
            min_shares: flags.amount("min-shares")?,
        },
        "remove-liquidity" => Action::Withdraw {
            shares: positive("shares")?,
            minimum: Pair {
                native: flags.amount("min-native")?,
                secondary: flags.amount("min-secondary")?,
            },
        },
        "swap" => Action::Swap {
            input: match flags.need("input")? {
                "native" => Input::Native,
                "secondary" => Input::Secondary,
                _ => return Err("expected --input native or secondary".into()),
            },
            amount: positive("amount")?,
            min_out: flags.amount("min-out")?,
            deadline: flags
                .need("deadline")?
                .parse()
                .map_err(|_| "invalid --deadline height")?,
        },
        _ => return Err("unknown pool command".into()),
    })
}

fn wallet_send(flags: &Flags) -> Result<(), String> {
    let recipient = Address::from_hex(flags.need("to")?).map_err(|_| "invalid --to hex address")?;
    let value = flags.amount("value")?;
    submit(flags, |sender, nonce| {
        Transaction::transfer(sender, recipient, value, nonce)
    })
}

fn wallet_bond(flags: &Flags) -> Result<(), String> {
    let amount = flags.amount("amount")?;
    let signer = flags.signer()?;
    let kem_key = signer
        .kem_key
        .ok_or("bonding needs a validator's keys: use --key-file or --dev-validator")?;
    require_staking(flags.rpc()?)?;
    submit(flags, |sender, nonce| Transaction {
        sender,
        nonce,
        fee_cap: 0,
        tip: 0,
        body: TxBody::Bond { kem_key, amount },
    })
}

fn wallet_unbond(flags: &Flags) -> Result<(), String> {
    let amount = flags.amount("amount")?;
    require_staking(flags.rpc()?)?;
    submit(flags, |sender, nonce| Transaction {
        sender,
        nonce,
        fee_cap: 0,
        tip: 0,
        body: TxBody::BeginUnbond { amount },
    })
}

fn wallet_unjail(flags: &Flags) -> Result<(), String> {
    require_staking(flags.rpc()?)?;
    submit(flags, |sender, nonce| Transaction {
        sender,
        nonce,
        fee_cap: 0,
        tip: 0,
        body: TxBody::Unjail,
    })
}

fn wallet_validator_action(command: &str, flags: &Flags) -> Result<(), String> {
    let digest = |name: &str| -> Result<[u8; 32], String> {
        let raw = flags.need(name)?;
        if raw.len() != 64 || !raw.is_ascii() {
            return Err(format!("--{name} requires 64 hex characters"));
        }
        Address::from_hex(raw)
            .map(|a| a.0)
            .map_err(|_| format!("invalid --{name}"))
    };
    let body = match command {
        "set-name" => TxBody::SetValidatorName {
            name: qubit_core::state::metadata::ValidatorName::parse(flags.need("name")?)
                .map_err(|_| "name must be 3-32 ASCII letters, digits, _, . or -")?,
        },
        "propose-upgrade" => TxBody::ProposeUpgrade {
            version: flags
                .need("version")?
                .parse()
                .map_err(|_| "invalid --version")?,
            release: digest("release")?,
            first: flags
                .need("first")?
                .parse()
                .map_err(|_| "invalid --first")?,
        },
        "ready" => TxBody::UpgradeReady {
            proposal: digest("proposal")?,
        },
        "withdraw-readiness" => TxBody::WithdrawReadiness {
            proposal: digest("proposal")?,
        },
        _ => return Err("unknown validator command".into()),
    };
    if flags.get("seed").is_some() {
        return Err("use a validator key".into());
    }
    submit(flags, |sender, nonce| Transaction {
        sender,
        nonce,
        fee_cap: 0,
        tip: 0,
        body,
    })
}

fn wallet_stake(flags: &Flags) -> Result<(), String> {
    let signer = flags.signer()?;
    let rpc_addr = flags.rpc()?;
    let info = rpc::rpc_get_chain_info(rpc_addr)?;
    println!("protocol version {}", info.protocol_version);
    println!("minimum bond {}", info.min_bond);
    match rpc::rpc_get_stake(rpc_addr, signer.dsa.public.0)? {
        None => println!("not registered as a validator"),
        Some(s) => {
            let status = match s.status {
                StakeStatus::Pending => "pending (bonded, not in the active set)".to_string(),
                StakeStatus::Active => "active".to_string(),
                StakeStatus::Jailed => format!("jailed until height {}", s.jailed_until),
            };
            println!("bonded {}", s.bonded);
            println!("unbonding {}", s.unbonding);
            println!("status {status}");
            if s.banned {
                println!("banned: this key can unbond but never bond again");
            }
        }
    }
    Ok(())
}

/// Staking transactions are refused before version 2, so say so up front
/// instead of letting the node reject a signed transaction.
fn require_staking(rpc_addr: SocketAddr) -> Result<(), String> {
    let info = rpc::rpc_get_chain_info(rpc_addr)?;
    if info.protocol_version < qubit_core::protocol::STAKING_VERSION {
        return Err(format!(
            "this network is on protocol version {}; staking starts at version {}",
            info.protocol_version,
            qubit_core::protocol::STAKING_VERSION
        ));
    }
    Ok(())
}

/// Build, sign and submit one transaction from the chosen signer, using the
/// node's chain id and the signer's current nonce.
fn submit(
    flags: &Flags,
    build: impl FnOnce([u8; qubit_crypto::DSA_PUBKEY_LEN], u64) -> Transaction,
) -> Result<(), String> {
    let signer = flags.signer()?;
    let rpc_addr = flags.rpc()?;
    let info = rpc::rpc_get_chain_info(rpc_addr)?;
    let chain_id = info.chain_id;
    let (_, nonce) = rpc::rpc_get_account(rpc_addr, signer.address())?;
    let mut body = build(signer.dsa.public.0, nonce);
    if matches!(body.body, TxBody::Pool(_))
        && info.protocol_version < qubit_core::state::upgrades::V7
    {
        return Err("pool operations require protocol v7".into());
    }
    if matches!(body.body, TxBody::AssetTransfer { .. })
        && info.protocol_version < qubit_core::state::upgrades::V6
    {
        return Err("asset transfers require protocol v6".into());
    }
    if matches!(body.body, TxBody::SetValidatorName { .. })
        && info.protocol_version < qubit_core::state::upgrades::V5
    {
        return Err("setting a validator name requires protocol v5".into());
    }
    if matches!(
        body.body,
        TxBody::ProposeUpgrade { .. }
            | TxBody::UpgradeReady { .. }
            | TxBody::WithdrawReadiness { .. }
    ) && !(qubit_core::state::upgrades::GOVERNANCE_VERSION..=qubit_core::state::upgrades::V8)
        .contains(&info.protocol_version)
    {
        return Err("upgrade transactions require protocol v3 through v8".into());
    }
    (body.fee_cap, body.tip) = flags.fees(&info)?;
    let sig = signer.dsa.sign(&body.signing_bytes(&chain_id));
    let signed = SignedTransaction {
        tx: body,
        signature: sig.0,
    };
    rpc::rpc_submit_tx(rpc_addr, &signed)?;
    println!("submitted tx hash={}", hex_encode(&signed.hash()));
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flags(args: &[&str]) -> Result<Flags, String> {
        Flags::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn a_repeated_or_stray_argument_is_refused() {
        assert!(flags(&["--seed", "1", "--seed", "2"]).is_err());
        assert!(flags(&["seed", "1"]).is_err());
        assert!(flags(&["--seed"]).is_err());
    }

    #[test]
    fn exactly_one_signer_is_required() {
        assert!(flags(&[]).unwrap().signer().is_err());
        assert!(flags(&["--seed", "1", "--dev-validator", "0"])
            .unwrap()
            .signer()
            .is_err());
        assert!(flags(&["--seed", "1"]).unwrap().signer().is_ok());
    }

    #[test]
    fn only_a_validator_signer_can_bond() {
        let account = flags(&["--seed", "1"]).unwrap().signer().unwrap();
        assert!(account.kem_key.is_none());
        let validator = flags(&["--dev-validator", "1"]).unwrap().signer().unwrap();
        assert!(validator.kem_key.is_some());
    }

    #[test]
    fn amounts_are_whole_base_units() {
        let f = flags(&["--amount", "1.5"]).unwrap();
        assert!(f.amount("amount").is_err());
        let f = flags(&["--amount", "340282366920938463463374607431768211455"]).unwrap();
        assert_eq!(f.amount("amount").unwrap(), u128::MAX);
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;
    #[test]
    fn commands_require_explicit_limits_and_direction() {
        let parse = |cmd, words: &str| {
            pool_action(
                cmd,
                &Flags::parse(
                    &words
                        .split_whitespace()
                        .map(String::from)
                        .collect::<Vec<_>>(),
                )
                .unwrap(),
            )
        };
        for (cmd, words) in [
            ("swap", "--input native --amount 100 --min-out 3"),
            (
                "swap",
                "--input unknown --amount 100 --min-out 3 --deadline 8",
            ),
            ("add-liquidity", "--max-native 1 --max-secondary 2"),
            ("remove-liquidity", "--shares 100 --min-secondary 1"),
        ] {
            assert!(parse(cmd, words).is_err());
        }
        assert!(parse(
            "swap",
            "--input secondary --amount 3 --min-out 1 --deadline 42"
        )
        .is_ok());
    }
}
