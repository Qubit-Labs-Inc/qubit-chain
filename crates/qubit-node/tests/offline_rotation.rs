//! Exercise the shipped commands with file-only handoffs and no node running.
use qubit_core::{Decode, SignedTransaction, ValidatorKeyMaterial};
use std::{fs, path::PathBuf, process::Command};

struct Ceremony(PathBuf);

impl Ceremony {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("qubit-rotation-{tag}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        for (id, name) in ["authority", "current", "incoming"].into_iter().enumerate() {
            let key = ValidatorKeyMaterial::dev_derived(id as u8);
            key.write(&path.join(name)).unwrap();
            fs::write(path.join(format!("{name}.pub")), key.export_pubkey_line(0)).unwrap();
        }
        Self(path)
    }
    fn run(&self, cmd: &str, ok: bool) {
        let out = Command::new(env!("CARGO_BIN_EXE_qubit-node"))
            .current_dir(&self.0)
            .arg("rotation")
            .args(cmd.split_whitespace())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(if ok { 0 } else { 1 }),
            "{cmd}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
impl Drop for Ceremony {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn separate_signers_verify_the_exact_intent_without_private_keys() {
    let c = Ceremony::new("handoff");
    let chain = "ab".repeat(32);
    let ctx=format!("--chain-id {chain} --first 121 --generation 1 --authority-pub authority.pub --current-pub current.pub --incoming-pub incoming.pub");
    let intent = format!("{ctx} --nonce 4 --fee-cap 40 --tip 2");
    let prove = format!("prove {ctx} --key-file incoming --out proof");
    let sign = format!("sign {intent} --proof proof --key-file authority --out tx");
    let verify = format!("verify {intent} --tx tx");
    fs::remove_file(c.0.join("current")).unwrap();
    c.run(
        &prove.replace("--key-file incoming", "--key-file authority"),
        false,
    );
    c.run(&prove, true);
    c.run(&prove, false);
    fs::remove_file(c.0.join("incoming")).unwrap();
    c.run(&sign.replace("121", "122"), false);
    c.run(&sign.replace("generation 1", "generation 2"), false);
    c.run(&sign.replace("tip 2", "tip 41"), false);
    c.run(&format!("{sign} --nonce 5"), false);
    c.run(&format!("{sign} --rpc nowhere"), false);
    let proof = fs::read(c.0.join("proof")).unwrap();
    let mut damaged = proof.clone();
    damaged[0] ^= 1;
    fs::write(c.0.join("proof"), damaged).unwrap();
    c.run(&sign, false);
    assert!(!c.0.join("tx").exists());
    fs::write(c.0.join("proof"), proof).unwrap();
    c.run(&sign, true);
    c.run(&sign, false);
    fs::remove_file(c.0.join("authority")).unwrap();
    c.run(&verify, true);
    for (from, to) in [
        ("nonce 4", "nonce 5"),
        ("tip 2", "tip 1"),
        ("cap 40", "cap 41"),
        ("121", "122"),
        ("current.pub", "authority.pub"),
        ("incoming.pub", "authority.pub"),
        ("generation 1", "generation 2"),
    ] {
        c.run(&verify.replace(from, to), false);
    }
    c.run(&verify.replace(&chain, &"cd".repeat(32)), false);
    let path = c.0.join("tx");
    let mut raw = fs::read(&path).unwrap();
    let (signed, n) = SignedTransaction::decode(&raw).unwrap();
    assert_eq!(n, raw.len());
    assert!(signed.verify(&[0xab; 32]));
    raw.push(1);
    fs::write(&path, &raw).unwrap();
    c.run(&verify, false);
    raw.pop();
    *raw.last_mut().unwrap() ^= 1;
    fs::write(&path, &raw).unwrap();
    c.run(&verify, false);
}

#[test]
fn restore_checks_both_keys_and_preserves_existing_destinations() {
    let c = Ceremony::new("restore");
    let args = "--key-file incoming --public-file incoming.pub";
    let restore = format!("restore {args} --out restored");
    c.run(&format!("check-backup {args}"), true);
    c.run(&restore.replace("incoming.pub", "authority.pub"), false);
    let public = fs::read_to_string(c.0.join("incoming.pub")).unwrap();
    let other = fs::read_to_string(c.0.join("current.pub")).unwrap();
    let mixed = format!(
        "{} kem={}",
        public.split_once(" kem=").unwrap().0,
        other.split_once(" kem=").unwrap().1
    );
    for bad in [
        mixed,
        format!("{public}\n{public}"),
        "0 dsa=ö kem=0".to_string(),
    ] {
        fs::write(c.0.join("bad.pub"), bad).unwrap();
        c.run(&restore.replace("incoming.pub", "bad.pub"), false);
        assert!(!c.0.join("restored").exists());
    }
    c.run(&restore, true);
    c.run(&restore, false);
    c.run(
        "restore --key-file authority --public-file authority.pub --out restored",
        false,
    );
    c.run(
        "check-backup --key-file restored --public-file incoming.pub",
        true,
    );
    c.run(
        "check-backup --key-file missing --public-file incoming.pub",
        false,
    );
    assert!(!c.0.join("missing").exists());
}
