use super::AssetError::*;
use super::*;
use crate::{Decode, Encode, ADDRESS_LEN};

const A: Address = Address([1; ADDRESS_LEN]);
const B: Address = Address([2; ADDRESS_LEN]);

#[test]
fn full_width_supply_and_self_transfer() {
    let mut ledger = Ledger::<{ Amount::MAX }>::default();
    ledger.mint(A, Amount::MAX).unwrap();
    let before = ledger.clone();
    ledger.transfer(A, A, Amount::MAX).unwrap();
    assert_eq!(ledger.mint(B, 1), Err(CapExceeded));
    assert_eq!(ledger.transfer(B, B, 1), Err(InsufficientBalance));
    assert_eq!(ledger, before);
    ledger.transfer(A, B, Amount::MAX).unwrap();
    assert_eq!(ledger.balances.len(), 1);
    ledger.burn(B, Amount::MAX).unwrap();
    assert!(ledger.balances.is_empty());
    assert_eq!(ledger.supply(), 0);
    assert_eq!(ledger.mint(A, 1), Err(CapExceeded));
}

#[test]
fn reject_inconsistent_restores() {
    type L = Ledger<100>;
    assert_eq!(L::restore([(A, 0)].into(), 0, 0), Err(ZeroAmount));
    assert_eq!(L::restore([(A, 1)].into(), 101, 100), Err(CapExceeded));
    assert_eq!(L::restore(BTreeMap::new(), 0, 1), Err(InvalidSupply));
    for actual in [89, 91] {
        assert_eq!(
            L::restore([(A, actual)].into(), 100, 10),
            Err(InvalidSupply)
        );
    }
    assert_eq!(
        L::restore([(A, Amount::MAX), (B, 1)].into(), 0, 0),
        Err(InvalidSupply)
    );
}

#[test]
fn separate_ledgers_do_not_share_balances_or_limits() {
    let mut first = Ledger::<50>::default();
    let mut second = Ledger::<10>::default();
    first.mint(A, 50).unwrap();
    second.mint(A, 10).unwrap();
    first.burn(A, 40).unwrap();
    assert_eq!(second.transfer(A, B, 11), Err(InsufficientBalance));
    second.transfer(A, B, 10).unwrap();
    assert_eq!((first.balance(A), first.balance(B)), (10, 0));
    assert_eq!((second.balance(A), second.balance(B)), (0, 10));
    assert_eq!((first.burned, second.burned), (40, 0));
}

#[test]
fn mixed_operations_match_independent_model_after_every_step() {
    // Small quantities let the reference model use ordinary integer arithmetic.
    const CAP: Amount = 1000;
    let addresses = [A, B, Address([3; ADDRESS_LEN]), Address([4; ADDRESS_LEN])];
    for seed in 1..=64u64 {
        let mut rng = seed;
        let mut next = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            rng >> 32
        };
        let mut ledger = Ledger::<CAP>::default();
        let mut model = [0u128; 4];
        let (mut issued, mut destroyed) = (0, 0);
        for step in 0..600 {
            let i = (next() % 4) as usize;
            let j = (next() % 4) as usize;
            let n = Amount::from(next() % 24);
            let op = next() % 4;
            let before = ledger.clone();
            let result = match op {
                0 => ledger.mint(addresses[i], n),
                1 => ledger.burn(addresses[i], n),
                _ => ledger.transfer(addresses[i], addresses[j], n),
            };
            let expected = if n == 0 {
                Err(ZeroAmount)
            } else if op == 0 {
                if issued + n > CAP {
                    Err(CapExceeded)
                } else {
                    issued += n;
                    model[i] += n;
                    Ok(())
                }
            } else if model[i] < n {
                Err(InsufficientBalance)
            } else {
                model[i] -= n;
                if op == 1 {
                    destroyed += n;
                } else {
                    model[j] += n;
                }
                Ok(())
            };
            assert_eq!(result, expected, "seed {seed} step {step}");
            if result.is_err() {
                assert_eq!(ledger, before, "seed {seed} step {step}");
            }
            assert_eq!(
                addresses.map(|a| ledger.balance(a)),
                model,
                "seed {seed} step {step}"
            );
            assert_eq!((ledger.minted, ledger.burned), (issued, destroyed));
            assert_eq!(ledger.supply(), model.iter().sum::<Amount>());
            let mut bytes = Vec::new();
            ledger.encode(&mut bytes);
            let (restored, used) = Ledger::decode(&bytes).unwrap();
            assert_eq!(used, bytes.len());
            assert_eq!(ledger, restored);
            ledger = restored;
        }
    }
}

#[test]
fn canonical_encoding_rejects_ambiguous_or_incomplete_rows() {
    type L = Ledger<100>;
    let mut original = L::default();
    original.mint(B, 30).unwrap();
    original.mint(A, 40).unwrap();
    original.burn(A, 10).unwrap();
    let mut bytes = Vec::new();
    original.encode(&mut bytes);
    let mut expected = Vec::new();
    70u128.encode(&mut expected);
    10u128.encode(&mut expected);
    2u64.encode(&mut expected);
    let start = expected.len();
    A.0.encode(&mut expected);
    30u128.encode(&mut expected);
    let second = expected.len();
    B.0.encode(&mut expected);
    30u128.encode(&mut expected);
    assert_eq!(bytes, expected);
    for end in 0..bytes.len() {
        assert!(L::decode(&bytes[..end]).is_err());
    }
    for (first, last) in [(B, A), (A, A)] {
        let mut bad = bytes.clone();
        bad[start..start + ADDRESS_LEN].copy_from_slice(&first.0);
        bad[second..second + ADDRESS_LEN].copy_from_slice(&last.0);
        assert!(L::decode(&bad).is_err());
    }
    let mut bad = bytes.clone();
    bad[start - 8..start].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(L::decode(&bad).is_err());
    bytes[0] += 1;
    assert!(L::decode(&bytes).is_err());
}
