//! Offline model for #72. One book represents one resource and entitlement
//! class. Its capacity starts with the allocator. No device IDs are needed.
//! Heights and authenticated callers are supplied by the test harness.

use std::collections::BTreeMap;
use std::ops::Range;

use qubit_core::{Address, Amount};

type Allocation = BTreeMap<Address, Amount>;

#[derive(Debug, PartialEq)]
enum Error {
    Invalid,
    Insufficient,
    Overflow,
}

#[derive(Clone, Debug, PartialEq)]
struct Book {
    height: u64,
    // Each entry applies until the next change. Keep history for replay tests.
    changes: BTreeMap<u64, Allocation>,
}

impl Book {
    fn new(allocator: Address, capacity: Amount) -> Result<Self, Error> {
        if capacity == 0 {
            return Err(Error::Invalid);
        }
        let initial = Allocation::from([(allocator, capacity)]);
        Ok(Self {
            height: 0,
            changes: BTreeMap::from([(0, initial)]),
        })
    }

    fn advance(&mut self, height: u64) -> Result<(), Error> {
        if height < self.height {
            return Err(Error::Invalid);
        }
        self.height = height;
        Ok(())
    }

    fn at(&self, height: u64) -> &Allocation {
        self.changes.range(..=height).next_back().unwrap().1
    }

    fn units(&self, holder: Address, height: u64) -> Amount {
        self.at(height).get(&holder).copied().unwrap_or(0)
    }

    fn assign(
        &mut self,
        caller: Address,
        recipient: Address,
        window: Range<u64>,
        units: Amount,
    ) -> Result<(), Error> {
        if window.is_empty() || window.start < self.height || units == 0 || caller == recipient {
            return Err(Error::Invalid);
        }

        // Work on a copy so a shortage midway through cannot partially settle.
        // A production index would need bounded work and storage fees.
        let mut next = self.changes.clone();
        for boundary in [window.start, window.end] {
            next.entry(boundary)
                .or_insert_with(|| self.at(boundary).clone());
        }
        for (_, allocation) in next.range_mut(window) {
            let held = allocation.get(&caller).copied().unwrap_or(0);
            let left = held.checked_sub(units).ok_or(Error::Insufficient)?;
            if left == 0 {
                allocation.remove(&caller);
            } else {
                allocation.insert(caller, left);
            }
            let balance = allocation.entry(recipient).or_default();
            *balance = balance.checked_add(units).ok_or(Error::Overflow)?;
        }

        // A return of identical rights automatically rejoins adjacent periods.
        let mut previous = None;
        next.retain(|_, allocation| {
            if previous.as_ref() == Some(&*allocation) {
                return false;
            }
            previous = Some(allocation.clone());
            true
        });
        self.changes = next;
        Ok(())
    }
}

const OWNER: Address = Address([1; 32]);
const ALICE: Address = Address([2; 32]);
const BOB: Address = Address([3; 32]);

#[test]
fn exclusive_domain_returns_without_a_sweep() {
    let mut book = Book::new(OWNER, 1).unwrap();
    book.assign(OWNER, ALICE, 10..40, 1).unwrap();
    book.advance(15).unwrap();
    book.assign(ALICE, BOB, 20..30, 1).unwrap();
    for (height, holder) in [(19, ALICE), (20, BOB), (29, BOB), (30, ALICE), (40, OWNER)] {
        assert_eq!(book.at(height), &Allocation::from([(holder, 1)]));
    }
    book.advance(30).unwrap();
    let before = book.clone();
    assert_eq!(book.assign(BOB, OWNER, 30..31, 1), Err(Error::Insufficient));
    assert_eq!(book.assign(BOB, OWNER, 29..30, 1), Err(Error::Invalid));
    assert_eq!(book.advance(29), Err(Error::Invalid));
    assert_eq!(book, before);
}

#[test]
fn pooled_capacity_splits_by_time_and_quantity() {
    let mut book = Book::new(OWNER, 4).unwrap();
    book.assign(OWNER, ALICE, 10..50, 4).unwrap();
    let original = book.clone();
    book.assign(ALICE, BOB, 20..30, 1).unwrap();
    assert_eq!(book.units(ALICE, 19), 4);
    assert_eq!(book.units(ALICE, 20), 3);
    assert_eq!(book.units(BOB, 29), 1);
    assert_eq!(book.units(ALICE, 30), 4);
    let before = book.clone();
    assert_eq!(book.assign(OWNER, BOB, 9..11, 1), Err(Error::Insufficient));
    assert_eq!(book.assign(ALICE, BOB, 15..35, 4), Err(Error::Insufficient));
    assert_eq!(book, before);
    book.assign(BOB, ALICE, 20..30, 1).unwrap();
    assert_eq!(book, original);
}

#[test]
fn boundaries_and_maximum_capacity() {
    assert_eq!(Book::new(OWNER, 0), Err(Error::Invalid));
    let mut book = Book::new(OWNER, Amount::MAX).unwrap();
    let end = u64::MAX;
    assert_eq!(book.assign(OWNER, ALICE, 1..1, 1), Err(Error::Invalid));
    assert_eq!(book.assign(OWNER, ALICE, 1..2, 0), Err(Error::Invalid));
    assert_eq!(book.assign(OWNER, OWNER, 1..2, 1), Err(Error::Invalid));
    book.assign(OWNER, ALICE, 0..end, Amount::MAX).unwrap();
    book.assign(ALICE, BOB, 1..end, 1).unwrap();
    book.assign(ALICE, BOB, 1..end, Amount::MAX - 1).unwrap();
    assert_eq!(book.units(BOB, end - 1), Amount::MAX);
    assert_eq!(book.units(OWNER, end), Amount::MAX);
}

#[test]
fn compare_every_transition_with_per_height_balances() {
    let mut book = Book::new(OWNER, 4).unwrap();
    let holders = [OWNER, ALICE, BOB];
    let mut balances = [[4_u128, 0, 0]; 9];
    for n in 0..200_usize {
        let from = n % 3;
        let to = (from + 1 + n / 3 % 2) % 3;
        let start = n * 5 % 8;
        let end = start + 1 + (n / 7) % (8 - start);
        let amount = (n / 11 % 4 + 1) as u128;
        let rows = &mut balances[start..end];
        let allowed = rows.iter().all(|row| row[from] >= amount);
        let window = start as u64..end as u64;
        let result = book.assign(holders[from], holders[to], window, amount);
        assert_eq!(result.is_ok(), allowed);
        if allowed {
            for row in rows {
                row[from] -= amount;
                row[to] += amount;
            }
        }
        for (height, row) in balances.iter().enumerate() {
            let actual = holders.map(|holder| book.units(holder, height as u64));
            assert_eq!(&actual, row);
        }
    }
}
