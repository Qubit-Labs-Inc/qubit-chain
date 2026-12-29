//! Offline release signing and a small, separately installed verifier.
//! The signature covers the exact bytes before any manifest parsing.
use qubit_crypto::{DsaKeypair, DsaPublicKey, DsaSignature};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};

fn create(path: &str, bytes: &[u8]) -> io::Result<()> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

fn read<const N: usize>(path: &str) -> io::Result<[u8; N]> {
    fs::read(path)?.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid release key or signature length",
        )
    })
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let [action, key, other] = args.as_slice() else {
        return Err(
            "keygen SEED PUBLIC | sign SEED SIG < manifest | verify PUBLIC SIG < manifest".into(),
        );
    };
    if action == "keygen" {
        let pair = DsaKeypair::generate();
        create(key, &pair.seed())?;
        create(other, &pair.public.0)?;
        return Ok(());
    }
    let mut msg = b"qubit/node-release/v1\0".to_vec();
    let size = io::stdin().take(8193).read_to_end(&mut msg)?;
    if !(1..=8192).contains(&size) {
        return Err("manifest size".into());
    }
    match action.as_str() {
        "sign" => create(other, &DsaKeypair::from_seed(read(key)?).sign(&msg).0)?,
        "verify" => {
            if !DsaPublicKey::from_bytes(read(key)?).verify(&msg, &DsaSignature(read(other)?)) {
                return Err("untrusted update".into());
            }
        }
        _ => return Err("unknown action".into()),
    }
    Ok(())
}
