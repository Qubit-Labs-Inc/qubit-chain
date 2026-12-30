use super::*;
use crate::ADDRESS_LEN;

const A: Address = Address([1; ADDRESS_LEN]);
const B: Address = Address([2; ADDRESS_LEN]);

fn example() -> Metadata {
    Metadata {
        name: "Example Token".into(),
        symbol: "EX1".into(),
        decimals: 9,
    }
}

#[test]
fn duplicate_labels_do_not_share_balances() {
    let mut tokens = TokenRegistry::default();
    let first = tokens.create(A, example(), Amount::MAX).unwrap();
    let second = tokens.create(B, example(), 42).unwrap();
    assert_eq!((first, second), (2, 3));
    assert_eq!(tokens.0[&first].creator, A);
    assert_eq!(tokens.0[&first].metadata, example());
    let untouched = tokens.0[&second].clone();

    tokens.transfer(first, A, A, Amount::MAX).unwrap();
    tokens.transfer(first, A, B, Amount::MAX).unwrap();
    assert!(!tokens.0[&first].ledger.balances.contains_key(&A));
    tokens.transfer(first, B, A, 1).unwrap();
    let ledger = &tokens.0[&first].ledger;
    assert_eq!(ledger.balance(A), 1);
    assert_eq!(ledger.balance(B), Amount::MAX - 1);
    assert_eq!(ledger.supply(), Amount::MAX);
    assert_eq!(tokens.0[&second], untouched);
}

#[test]
fn invalid_creation_never_consumes_an_id() {
    let mut tokens = TokenRegistry::default();
    for symbol in ["", "X", "QBT", "qbt", "A B", "1X", "ABCDEFGHIJKLM"] {
        let mut meta = example();
        meta.symbol = symbol.into();
        assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    }
    for name in ["", " A", "A ", "A\nB", "🪙", &"a".repeat(65)] {
        let mut meta = example();
        meta.name = name.into();
        assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    }
    let mut meta = example();
    meta.decimals = 19;
    assert_eq!(tokens.create(A, meta, 1), Err(Error::InvalidMetadata));
    let zero = Error::Accounting(AssetError::ZeroAmount);
    assert_eq!(tokens.create(A, example(), 0), Err(zero));
    assert_eq!(tokens, TokenRegistry::default());
    assert_eq!(tokens.create(A, example(), 1), Ok(2));
}

#[test]
fn rejected_transfers_leave_all_assets_unchanged() {
    let mut tokens = TokenRegistry::default();
    let id = tokens.create(A, example(), 5).unwrap();
    let other = tokens.create(B, example(), 10).unwrap();
    let before = tokens.clone();
    for unknown in [0, SECONDARY_ID, other + 1] {
        let result = tokens.transfer(unknown, A, B, 1);
        assert_eq!(result, Err(Error::UnknownAsset));
    }
    let zero = Error::Accounting(AssetError::ZeroAmount);
    let short = Error::Accounting(AssetError::InsufficientBalance);
    assert_eq!(tokens.transfer(id, A, B, 0), Err(zero));
    assert_eq!(tokens.transfer(id, A, B, 6), Err(short));
    assert_eq!(tokens.transfer(id, B, B, 1), Err(short));
    assert_eq!(tokens.transfer(other, A, B, 1), Err(short));
    assert_eq!(tokens, before);
}

#[test]
fn last_id_is_usable_once_without_wrapping() {
    let mut tokens = TokenRegistry::default();
    let id = tokens.create(A, example(), 1).unwrap();
    let token = tokens.0.remove(&id).unwrap();
    tokens.0.insert(u32::MAX - 1, token);
    assert_eq!(tokens.create(B, example(), 2), Ok(u32::MAX));
    let before = tokens.clone();
    assert_eq!(tokens.create(A, example(), 3), Err(Error::Exhausted));
    assert_eq!(tokens, before);
}
