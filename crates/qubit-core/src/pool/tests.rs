use super::*;
use crate::{Decode, Encode, ADDRESS_LEN};

const A: Address = Address([1; ADDRESS_LEN]);
const B: Address = Address([2; ADDRESS_LEN]);
fn pair(native: Amount, secondary: Amount) -> Pair {
    Pair { native, secondary }
}

fn seeded() -> Pool {
    let mut p = Pool::default();
    let mut wallet = pair(10_000, 40_000);
    let all = wallet;
    assert_eq!(p.deposit(A, &mut wallet, all, 19_000), Ok((all, 19_000)));
    assert_eq!(wallet, Pair::default());
    p
}

fn restore(p: &Pool) -> Pool {
    let mut bytes = vec![];
    p.encode(&mut bytes);
    let (restored, used) = Pool::decode(&bytes).unwrap();
    assert_eq!(used, bytes.len());
    assert_eq!(&restored, p);
    restored
}

#[test]
fn lock_survives_exit_and_deposits_keep_surplus() {
    let mut p = seeded();
    let mut wallet = pair(500, 10_000);
    let max = wallet;
    assert_eq!(
        p.deposit(B, &mut wallet, max, 1000),
        Ok((pair(500, 2000), 1000))
    );
    assert_eq!(wallet, pair(0, 8000));
    assert_eq!(
        p.withdraw(B, &mut wallet, 1000, pair(500, 2000)),
        Ok(pair(500, 2000))
    );
    assert_eq!(wallet, max);
    assert!(!p.shares.contains_key(&B));
    p.withdraw(A, &mut wallet, 19_000, Pair::default()).unwrap();
    assert_eq!(p.total_shares(), LOCKED);
    assert_eq!(p.reserves(), pair(500, 2000));
    assert!(p.shares.is_empty());
    let mut p = restore(&p);
    assert_eq!(
        p.withdraw(A, &mut wallet, 1, Pair::default()),
        Err(InsufficientShares)
    );
    assert_eq!(
        p.deposit(B, &mut wallet, pair(10, 19), 9),
        Ok((pair(5, 18), 9))
    );
}

#[test]
fn guards_are_atomic_and_deadline_is_inclusive() {
    let mut p = Pool::default();
    let mut w = pair(1000, 1000);
    let original = w;
    assert_eq!(p.deposit(A, &mut w, original, 0), Err(TooSmall));
    assert_eq!(p.quote(Input::Native, 1), Err(Empty));
    assert_eq!(p, restore(&Pool::default()));
    p = seeded();
    let before = p.clone();
    assert_eq!(p.deposit(B, &mut w, pair(100, 400), 201), Err(Slippage));
    assert_eq!(
        p.deposit(B, &mut w, pair(500, 2000), 0),
        Err(InsufficientFunds)
    );
    assert_eq!(p.withdraw(A, &mut w, 100, pair(51, 0)), Err(Slippage));
    assert_eq!(p.withdraw(A, &mut w, 100, pair(0, 201)), Err(Slippage));
    assert_eq!(
        p.withdraw(B, &mut w, 100, Pair::default()),
        Err(InsufficientShares)
    );
    assert_eq!(p.withdraw(A, &mut w, 1, Pair::default()), Err(TooSmall));
    assert_eq!(p.swap(&mut w, Input::Native, 1000, 0, 9, 10), Err(Expired));
    assert_eq!(
        p.swap(&mut w, Input::Native, 1000, 3637, 10, 10),
        Err(Slippage)
    );
    assert_eq!(
        p.swap(&mut w, Input::Secondary, 1, 0, 10, 10),
        Err(TooSmall)
    );
    assert_eq!(
        p.swap(&mut w, Input::Native, 1001, 0, 10, 10),
        Err(InsufficientFunds)
    );
    assert_eq!(p, before);
    assert_eq!(w, original);
    assert_eq!(p.swap(&mut w, Input::Native, 1000, 3636, 10, 10), Ok(3636));
    assert_eq!(p.swap(&mut w, Input::Secondary, 3636, 999, 10, 10), Ok(999));
    assert_eq!(w, pair(999, 1000));
}

#[test]
fn wide_reserves_and_overflow_roll_back() {
    let max = Amount::MAX;
    let mut p = Pool::default();
    let mut w = pair(max, max);
    let initial = w;
    p.deposit(A, &mut w, initial, 0).unwrap();
    let before = p.clone();
    assert_eq!(p.swap(&mut w, Input::Native, 1, 0, 1, 1), Err(Overflow));
    assert_eq!(p.deposit(A, &mut w, pair(1, 1), 0), Err(Overflow));
    assert_eq!(p, before);
    p.withdraw(A, &mut w, max - LOCKED, Pair::default())
        .unwrap();
    assert_eq!(w, pair(max - LOCKED, max - LOCKED));
    assert_eq!(p.reserves(), pair(LOCKED, LOCKED));
    let mut p = seeded();
    let before = p.clone();
    assert_eq!(p.withdraw(A, &mut w, 2000, Pair::default()), Err(Overflow));
    assert_eq!(p.swap(&mut w, Input::Native, 1000, 0, 1, 1), Err(Overflow));
    assert_eq!(p, before);
    assert_eq!(w, pair(max - LOCKED, max - LOCKED));
}

#[test]
fn malformed_snapshots_cannot_create_shares() {
    let mut p = seeded();
    let mut w = pair(500, 2000);
    p.deposit(B, &mut w, pair(500, 2000), 0).unwrap();
    let mut bytes = vec![];
    p.encode(&mut bytes);
    for end in 0..bytes.len() {
        assert!(Pool::decode(&bytes[..end]).is_err());
    }
    for (index, value) in [(0, 0), (32, 1), (56 + ADDRESS_LEN, 0)] {
        let mut bad = bytes.clone();
        bad[index..index + 16].copy_from_slice(&(value as u128).to_le_bytes());
        assert!(Pool::decode(&bad).is_err());
    }
    let mut bad = bytes.clone();
    bad[48..56].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(Pool::decode(&bad).is_err());
    for owner in [A, Address([0; ADDRESS_LEN])] {
        let mut bad = bytes.clone();
        let second = 56 + ADDRESS_LEN + 16;
        bad[second..second + ADDRESS_LEN].copy_from_slice(&owner.0);
        assert!(Pool::decode(&bad).is_err());
    }
}

#[test]
fn mixed_operations_conserve_both_assets_across_restarts() {
    let mut p = seeded();
    let owners = [A, B, Address([3; ADDRESS_LEN])];
    let mut wallets = [pair(200_000, 200_000); 3];
    let mut seed = 42u64;
    let mut pick = |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) % n
    };
    let mut successes = [0; 4];
    for h in 1..=12_000 {
        let i = pick(3) as usize;
        let op = pick(4) as usize;
        let before = (p.clone(), wallets);
        let n = pick(4000) as u128;
        let minimum = pick(500) as u128;
        let w = &mut wallets[i];
        let old = p.reserves();
        let ok = match op {
            0 => p
                .deposit(owners[i], w, pair(n, pick(8000) as u128), minimum)
                .is_ok(),
            1 => p.withdraw(owners[i], w, n, pair(minimum, minimum)).is_ok(),
            _ => {
                let input = if op == 2 {
                    Input::Native
                } else {
                    Input::Secondary
                };
                let deadline = if pick(8) == 0 { h - 1 } else { h };
                let swapped = p.swap(w, input, n, minimum, deadline, h).is_ok();
                let new = p.reserves();
                // This fixture fits in u128, independent of the wide math.
                assert!(new.native * new.secondary >= old.native * old.secondary);
                swapped
            }
        };
        if ok {
            successes[op] += 1;
        } else {
            assert_eq!((&p, wallets), (&before.0, before.1), "step {h}");
        }
        let total = wallets
            .iter()
            .fold(p.reserves(), |sum, w| sum.add(*w).unwrap());
        assert_eq!(total, pair(610_000, 640_000), "step {h}");
        assert_eq!(
            p.total_shares(),
            LOCKED + owners.iter().map(|&a| p.shares_of(a)).sum::<u128>()
        );
        p = restore(&p);
    }
    assert!(successes.iter().all(|&n| n > 100));
}
