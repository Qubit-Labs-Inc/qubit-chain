use sha3::{Digest, Sha3_256};

pub const HASH_LEN: usize = 32;

pub type Hash256 = [u8; HASH_LEN];

/// SHA3-256 over the concatenation of successive byte slices.
#[derive(Default)]
pub struct HashWriter(Sha3_256);

impl HashWriter {
    pub fn write(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> Hash256 {
        self.0.finalize().into()
    }
}

/// Compute SHA3-256 over arbitrary bytes.
pub fn hash256(data: &[u8]) -> Hash256 {
    let mut hasher = Sha3_256::new();
    hasher.update(data);
    hasher.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_is_deterministic() {
        let a = hash256(b"qubit");
        let b = hash256(b"qubit");
        assert_eq!(a, b);
        assert_ne!(a, hash256(b"Qubit"));
    }

    #[test]
    fn streamed_hash_matches_single_buffer_at_boundaries() {
        let bytes = (0..70000).map(|i| i as u8).collect::<Vec<_>>();
        for width in [1, 135, 136, 137, 32767, 32768, 32769] {
            let mut writer = HashWriter::default();
            for chunk in bytes.chunks(width) {
                writer.write(chunk);
                writer.write(&[]);
            }
            assert_eq!(writer.finish(), hash256(&bytes));
        }
        assert_eq!(HashWriter::default().finish(), hash256(&[]));
    }
}
