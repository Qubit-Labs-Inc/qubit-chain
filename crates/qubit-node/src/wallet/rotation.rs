//! Offline only. The authority constructs the transaction from local inputs.
//! The only incoming binary it signs over is a verified possession signature.
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

use qubit_core::rotation::{Role, RotationContext, RotationProof};
use qubit_core::{
    Address, Decode, Encode, SignedTransaction, Transaction, TxBody, ValidatorKeyMaterial,
    ValidatorSetKeys,
};
use qubit_crypto::{DsaPublicKey, DsaSignature, DSA_SIG_LEN};
use qubit_network::NodeId;

use super::{hex_encode, Flags};

const HELP: &str = "qubit-node rotation <command> [flags]
  prove  CONTEXT --key-file INCOMING --out POSSESSION
  sign   CONTEXT COST --proof POSSESSION --key-file AUTHORITY --out TX
  verify CONTEXT COST --tx TX
  check-backup --key-file RESTORED --public-file TRUSTED
  restore --key-file BACKUP --public-file TRUSTED --out NEW_KEY
CONTEXT = --chain-id HEX --authority-pub FILE --current-pub FILE --incoming-pub FILE --generation N --first HEIGHT
COST = --nonce N --fee-cap UNITS --tip UNITS
Use key export-pubkey --id 0 for each public file. No RPC or broadcast.
Verify context independently. Offline checks cannot establish live eligibility.";

fn read(path: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut buf))
        .map_err(|e| format!("read {path}: {e}"))?;
    if buf.len() > limit {
        return Err("oversized rotation input".into());
    }
    Ok(buf)
}

fn save(path: &str, bytes: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut f = options
        .open(path)
        .map_err(|e| format!("create {path}: {e}"))?;
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("persist {path}: {e}"))
}

fn public(path: &str) -> Result<ValidatorSetKeys, String> {
    let data = read(path, 8192)?;
    let invalid = "expected one ASCII key export with --id 0";
    let line = std::str::from_utf8(&data)
        .map_err(|_| invalid)?
        .trim_end_matches(['\r', '\n']);
    let fields: Vec<_> = line.split(' ').collect();
    if !line.is_ascii()
        || fields.len() != 3
        || fields[0] != "0"
        || !fields[1].starts_with("dsa=")
        || !fields[2].starts_with("kem=")
        || line.contains(['#', '\n', '\r'])
    {
        return Err(invalid.into());
    }
    ValidatorSetKeys::parse(line).map_err(|_| invalid.into())
}

fn load(flags: &Flags, expected: &DsaPublicKey) -> Result<ValidatorKeyMaterial, String> {
    let key = ValidatorKeyMaterial::load(Path::new(flags.need("key-file")?))
        .map_err(|_| "cannot load private key, check file and permissions")?;
    if key.dsa.public != *expected {
        return Err("private key does not match expected role".into());
    }
    Ok(key)
}

fn check_backup(flags: &Flags) -> Result<(), String> {
    let trusted = public(flags.need("public-file")?)?;
    let key = load(flags, trusted.dsa(0))?;
    self_test(&trusted, &key)?;
    if let Some(path) = flags.get("out") {
        // Reuse exclusive creation and owner-only Unix permissions. Never
        // replace the active key or reset a signing journal during recovery.
        let dest = Path::new(path);
        key.write(dest)
            .map_err(|_| "cannot create new key file, check destination")?;
        let restored =
            ValidatorKeyMaterial::load(dest).map_err(|_| "cannot reload restored file")?;
        self_test(&trusted, &restored)?;
        println!(
            "restored and reloaded {}",
            NodeId::from_public_key(trusted.dsa(0))
        );
    } else {
        println!(
            "backup verified {}",
            NodeId::from_public_key(trusted.dsa(0))
        );
    }
    Ok(())
}

fn self_test(trusted: &ValidatorSetKeys, key: &ValidatorKeyMaterial) -> Result<(), String> {
    trusted
        .assert_local_keys(0, &key.dsa.public, &key.kem.public)
        .map_err(|_| "backup public keys differ")?;
    let challenge = b"qubit/offline-backup-check/v1";
    let (ct, secret) = trusted
        .kem(0)
        .try_encapsulate()
        .map_err(|_| "invalid transport key")?;
    if !trusted.dsa(0).verify(challenge, &key.dsa.sign(challenge))
        || key.kem.decapsulate(&ct) != secret
    {
        return Err("restored key self-test failed".into());
    }
    Ok(())
}

struct Plan {
    ctx: RotationContext,
    incoming: DsaPublicKey,
}

impl Plan {
    fn parse(f: &Flags) -> Result<Self, String> {
        let pk =
            |name| -> Result<DsaPublicKey, String> { Ok(public(f.need(name)?)?.dsa(0).clone()) };
        let ctx = RotationContext {
            chain_id: Address::from_hex(f.need("chain-id")?)
                .map_err(|_| "expected 64 hex digits for chain ID")?
                .0,
            authority: pk("authority-pub")?,
            current: pk("current-pub")?,
            generation: f
                .need("generation")?
                .parse()
                .map_err(|_| "invalid generation")?,
            effective_height: f
                .need("first")?
                .parse()
                .map_err(|_| "invalid activation height")?,
        };
        let incoming = pk("incoming-pub")?;
        if ctx.effective_height <= 1
            || ctx.generation == u64::MAX
            || (ctx.generation == 0) != (ctx.authority == ctx.current)
            || incoming == ctx.current
            || incoming == ctx.authority
        {
            return Err("inconsistent rotation context".into());
        }
        Ok(Self { ctx, incoming })
    }

    fn transaction(&self, f: &Flags, proof: RotationProof) -> Result<Transaction, String> {
        let fee_cap = f.amount("fee-cap")?;
        let tip = f.amount("tip")?;
        let nonce = f.need("nonce")?.parse().map_err(|_| "invalid nonce")?;
        if tip > fee_cap || nonce == u64::MAX {
            return Err("invalid nonce or tip above fee cap".into());
        }
        Ok(Transaction {
            sender: self.ctx.authority.0,
            nonce,
            fee_cap,
            tip,
            body: TxBody::RotateSigner {
                first: self.ctx.effective_height,
                proof: Box::new(proof),
            },
        })
    }

    fn sign(&self, f: &Flags) -> Result<SignedTransaction, String> {
        let possession = DsaSignature(
            read(f.need("proof")?, DSA_SIG_LEN)?
                .try_into()
                .map_err(|_| "invalid possession length")?,
        );
        if !self.incoming.verify(
            &self.ctx.signing_bytes(&self.incoming, Role::Incoming),
            &possession,
        ) {
            return Err("possession does not match the expected rotation".into());
        }
        let authority = load(f, &self.ctx.authority)?;
        let proof = RotationProof {
            incoming: self.incoming.clone(),
            possession,
            authorization: authority
                .dsa
                .sign(&self.ctx.signing_bytes(&self.incoming, Role::Authority)),
        };
        let tx = self.transaction(f, proof)?;
        let signature = authority.dsa.sign(&tx.signing_bytes(&self.ctx.chain_id)).0;
        Ok(SignedTransaction { tx, signature })
    }

    fn verify(&self, f: &Flags, signed: &SignedTransaction) -> Result<(), String> {
        let TxBody::RotateSigner { proof, .. } = &signed.tx.body else {
            return Err("expected rotation transaction".into());
        };
        if proof.incoming != self.incoming
            || signed.tx != self.transaction(f, *proof.clone())?
            || !signed.verify(&self.ctx.chain_id)
            || proof.verify(&self.ctx).is_err()
        {
            return Err("transaction differs from expected rotation or signatures invalid".into());
        }
        Ok(())
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let Some((cmd, args)) = args.split_first() else {
        return Err(HELP.into());
    };
    let f = Flags::parse(args)?;
    let extra: &[&str] = match cmd.as_str() {
        "--help" | "-h" => {
            println!("{HELP}");
            return Ok(());
        }
        "restore" => &["key-file", "public-file", "out"],
        "check-backup" => &["key-file", "public-file"],
        "prove" => &["key-file", "out"],
        "sign" => &["key-file", "proof", "out", "nonce", "fee-cap", "tip"],
        "verify" => &["tx", "nonce", "fee-cap", "tip"],
        _ => return Err(HELP.into()),
    };
    let context = [
        "chain-id",
        "generation",
        "first",
        "authority-pub",
        "current-pub",
        "incoming-pub",
    ];
    for name in f.0.keys() {
        if !extra.contains(&name.as_str())
            && (matches!(cmd.as_str(), "check-backup" | "restore")
                || !context.contains(&name.as_str()))
        {
            return Err(format!("unexpected --{name}"));
        }
    }
    for name in extra {
        f.need(name)?;
    }
    if matches!(cmd.as_str(), "check-backup" | "restore") {
        return check_backup(&f);
    }
    let plan = Plan::parse(&f)?;
    if cmd == "prove" {
        let key = load(&f, &plan.incoming)?;
        let sig = key
            .dsa
            .sign(&plan.ctx.signing_bytes(&plan.incoming, Role::Incoming));
        return save(f.need("out")?, &sig.0);
    }
    let signed = if cmd == "sign" {
        plan.sign(&f)?
    } else {
        let bytes = read(f.need("tx")?, 16384)?;
        let (s, n) = SignedTransaction::decode(&bytes).map_err(|_| "invalid signed transaction")?;
        if n != bytes.len() {
            return Err("trailing transaction data".into());
        }
        s
    };
    plan.verify(&f, &signed)?;
    if cmd == "sign" {
        let mut bytes = Vec::new();
        signed.encode(&mut bytes);
        save(f.need("out")?, &bytes)?;
    }
    println!("verified tx hash={}", hex_encode(&signed.hash()));
    Ok(())
}
