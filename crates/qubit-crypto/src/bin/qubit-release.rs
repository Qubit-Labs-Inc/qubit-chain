//! Offline release signing and a small, separately installed verifier.
//! The signature covers the exact bytes before any manifest parsing.
use qubit_crypto::{DsaKeypair, DsaPublicKey, DsaSignature};
use sha2::{Digest, Sha256};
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

// Bind the archive to its sequence and channel, separately from update manifests.
// Operators must use an independently trusted verifier before extraction.
fn bundle_message(file: &str, sequence: &str) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let number = sequence.parse::<u64>()?;
    if number == 0 || number.to_string() != sequence {
        return Err("invalid sequence".into());
    }
    let mut file = fs::File::open(file)?;
    let mut hash = Sha256::new();
    if io::copy(&mut file, &mut hash)? == 0 {
        return Err("empty bundle".into());
    }
    let digest = hash.finalize();
    println!("linux-x86_64-gnu sequence {number} SHA256 {digest:x}");
    let mut message = b"qubit/bootstrap/v1/qubit-testnet-1/linux-x86_64-gnu\0".to_vec();
    message.extend_from_slice(&number.to_be_bytes());
    message.extend_from_slice(&digest);
    Ok(message)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [action, key, sig, bundle, sequence] = args.as_slice() {
        let message = bundle_message(bundle, sequence)?;
        match action.as_str() {
            "sign-bundle" => create(sig, &DsaKeypair::from_seed(read(key)?).sign(&message).0)?,
            "verify-bundle" => {
                if !DsaPublicKey::from_bytes(read(key)?).verify(&message, &DsaSignature(read(sig)?))
                {
                    return Err("untrusted bootstrap".into());
                }
                println!("Verified bootstrap signature");
            }
            _ => {
                return Err("expected sign-bundle or verify-bundle KEY SIG ARCHIVE SEQUENCE".into())
            }
        }
        return Ok(());
    }
    let [action, key, other] = args.as_slice() else {
        return Err(
            "keygen SEED PUBLIC | sign SEED SIG < manifest | verify PUBLIC SIG < manifest".into(),
        );
    };
    if action == "keygen" {
        if key == other || std::path::Path::new(other).try_exists()? {
            return Err("choose two new distinct paths".into());
        }
        let pair = DsaKeypair::generate();
        create(key, &pair.seed())?;
        create(other, &pair.public.0)?;
        println!("Public key SHA256 {:x}", Sha256::digest(pair.public.0));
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
