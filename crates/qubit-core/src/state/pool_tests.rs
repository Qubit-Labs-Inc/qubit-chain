use super::*;
use crate::genesis::dev_keypair;
use crate::pool::{Action, Input, Pair, PoolError};

fn address(i: u8) -> Address {
    Address::from_public_key(&dev_keypair(i).public.0)
}

pub(super) fn parent(release: [u8; 32]) -> StateMachine {
    let mut sm = asset_parent(upgrades::v6_release());
    sm.migrate_for_block(81).unwrap();
    sm.assets.mint(address(0), 200_000).unwrap();
    sm.assets.mint(address(1), 100_000).unwrap();
    let proposal = submit(
        &mut sm,
        0,
        82,
        TxBody::ProposeUpgrade {
            version: 7,
            release,
            first: 101,
        },
    )
    .unwrap();
    for id in 0..3 {
        submit(&mut sm, id, 83, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(90, 6).unwrap();
    let mut sm = restart(&sm, 90);
    sm.settle_staking(100, 6).unwrap();
    restart(&sm, 100)
}

fn sign(sm: &StateMachine, i: u8, action: Action) -> SignedTransaction {
    let key = dev_keypair(i);
    let tx = Transaction {
        sender: key.public.0,
        nonce: sm.account(&address(i)).unwrap().nonce,
        fee_cap: 5,
        tip: 2,
        body: TxBody::Pool(action),
    };
    let signature = key.sign(&tx.signing_bytes(sm.chain_id())).0;
    SignedTransaction { tx, signature }
}
fn deposit(amount: Amount) -> Action {
    Action::Deposit {
        limits: Pair {
            native: amount,
            secondary: amount,
        },
        min_shares: 1,
    }
}

#[test]
fn v7_gate_receipts_and_empty_migration() {
    let mut wrong = parent([7; 32]);
    let before = wrong.export_snapshot();
    assert!(!wrong.supports_height(101));
    assert_eq!(
        wrong.migrate_for_block(101),
        Err(CoreError::UpgradeRequired {
            height: 101,
            version: 7
        })
    );
    assert_eq!(wrong.export_snapshot(), before);
    let mut sm = parent(upgrades::v7_release());
    let mut expected = sm.export_snapshot();
    let tx = sign(&sm, 0, deposit(10_000));
    for h in [100, 101] {
        assert_eq!(
            sm.apply_transaction(&tx, sm.tx_context(h)),
            Err(CoreError::PoolNotActive)
        );
        assert_eq!(sm.export_snapshot(), expected);
    }
    assert!(sm.liquidity_pool().is_none());
    let mut replay = restart(&sm, 100);
    let proposal = expected.upgrades.scheduled.unwrap();
    expected.upgrades = Upgrades {
        v4: sm.upgrades.v4.clone(),
        v5: sm.upgrades.v5.clone(),
        v6: sm.upgrades.v6.clone(),
        v7: Some(upgrades::Approval {
            proposal,
            first: 101,
            release: upgrades::v7_release(),
        }),
        ..Default::default()
    };
    sm.migrate_for_block(101).unwrap();
    assert_eq!(sm.export_snapshot(), expected);
    assert!(sm.migrate_for_block(101).is_err());
    replay.migrate_for_block(101).unwrap();
    assert_eq!(sm.state_root(), restart(&replay, 101).state_root());
    sm.settle_staking(110, 7).unwrap();
    assert_eq!(restart(&sm, 110).upgrades.v7, expected.upgrades.v7);
}

#[test]
fn signed_pool_operations_conserve_funds_and_preserve_other_providers() {
    let mut sm = parent(upgrades::v7_release());
    sm.migrate_for_block(101).unwrap();
    sm.base_fee = 3;
    let supply = sm.total_supply().unwrap();
    let mut ctx = sm.tx_context(102);
    let proposer = Address([33; 32]);
    ctx.proposer = Some(proposer);
    let mut replay = restart(&sm, 101);
    let mut steps = 0;
    for (id, action) in [
        (0, deposit(100_000)),
        (1, deposit(10_000)),
        (
            1,
            Action::Swap {
                input: Input::Native,
                amount: 1000,
                min_out: 990,
                deadline: 102,
            },
        ),
        (
            0,
            Action::Swap {
                input: Input::Secondary,
                amount: 500,
                min_out: 490,
                deadline: 103,
            },
        ),
        (
            1,
            Action::Withdraw {
                shares: 10_000,
                minimum: Pair {
                    native: 9000,
                    secondary: 9000,
                },
            },
        ),
    ] {
        steps += 1;
        let signed = sign(&sm, id, action);
        let mut bytes = vec![];
        signed.encode(&mut bytes);
        let (decoded, used) = SignedTransaction::decode(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        let before = sm.export_snapshot();
        sm.validate_transaction(&signed, ctx).unwrap();
        assert_eq!(sm.export_snapshot(), before);
        sm.apply_transaction(&signed, ctx).unwrap();
        replay.apply_transaction(&decoded, ctx).unwrap();
        assert_eq!(sm.state_root(), replay.state_root());
        let after = sm.export_snapshot();
        assert!(matches!(
            sm.apply_transaction(&signed, ctx),
            Err(CoreError::InvalidNonce { .. })
        ));
        assert_eq!(sm.export_snapshot(), after);
        let pool = sm.liquidity_pool().unwrap();
        assert_eq!(pool.shares_of(address(0)), 99_000);
        assert_eq!(
            pool.total_shares(),
            1000 + pool.shares_of(address(0)) + pool.shares_of(address(1))
        );
        assert_eq!(sm.total_supply().unwrap(), supply - steps * 3);
        assert_eq!(sm.account(&proposer).unwrap().balance, steps * 2);
        assert_eq!(sm.asset_supply(1), Some(300_000));
        assert_eq!(
            sm.assets.balance(address(0))
                + sm.assets.balance(address(1))
                + pool.reserves().secondary,
            300_000
        );
        if steps == 1 {
            assert_eq!(
                sm.account(&address(0)).unwrap().balance,
                before
                    .accounts
                    .iter()
                    .find(|(a, _)| *a == address(0))
                    .unwrap()
                    .1
                    .balance
                    - 100_005
            );
            let mut bad = after.clone();
            bad.pool = Default::default();
            let mut bytes = vec![];
            bad.encode(&mut bytes);
            assert!(StateSnapshot::decode(&bytes).is_err());
            let mut altered = sm.clone();
            altered.pool = Default::default();
            assert_ne!(sm.state_root(), altered.state_root());
        }
        replay = restart(&sm, 102);
    }
    assert_eq!(sm.pool.shares_of(address(1)), 0);
}

#[test]
fn rejected_pool_actions_are_atomic_and_sign_all_limits() {
    let mut sm = parent(upgrades::v7_release());
    sm.migrate_for_block(101).unwrap();
    sm.base_fee = 3;
    let mut ctx = sm.tx_context(102);
    ctx.proposer = Some(address(0));
    let tx = sign(&sm, 0, deposit(100_000));
    let native = sm.account(&address(0)).unwrap().balance;
    sm.apply_transaction(&tx, ctx).unwrap();
    assert_eq!(sm.account(&address(0)).unwrap().balance, native - 100_003);
    let before = sm.export_snapshot();
    let swap = |min_out, deadline| Action::Swap {
        input: Input::Native,
        amount: 100,
        min_out,
        deadline,
    };
    for (op, err) in [
        (swap(100, 102), PoolError::Slippage),
        (swap(1, 101), PoolError::Expired),
        (deposit(100_001), PoolError::InsufficientFunds),
        (
            Action::Withdraw {
                shares: 99_001,
                minimum: Pair::default(),
            },
            PoolError::InsufficientShares,
        ),
    ] {
        let signed = sign(&sm, 0, op);
        assert_eq!(
            sm.apply_transaction(&signed, ctx),
            Err(CoreError::Pool(err))
        );
        assert_eq!(before, sm.export_snapshot());
    }
    let signed = sign(&sm, 0, swap(1, 102));
    for op in [swap(2, 102), swap(1, 103), deposit(100)] {
        let mut changed = signed.clone();
        changed.tx.body = TxBody::Pool(op);
        assert_eq!(
            sm.apply_transaction(&changed, ctx),
            Err(CoreError::InvalidSignature)
        );
    }
    assert_eq!(before, sm.export_snapshot());
    sm.accounts.get_mut(&address(0)).unwrap().balance = 4;
    let before = sm.export_snapshot();
    let withdraw = sign(
        &sm,
        0,
        Action::Withdraw {
            shares: 1000,
            minimum: Pair::default(),
        },
    );
    assert!(matches!(
        sm.apply_transaction(&withdraw, ctx),
        Err(CoreError::InsufficientBalance { .. })
    ));
    assert_eq!(before, sm.export_snapshot());
}

#[test]
fn pool_wire_is_canonical_and_every_limit_is_signed() {
    let key = dev_keypair(0);
    let chain = [9; 32];
    let actions = [
        deposit(1234),
        Action::Withdraw {
            shares: 10,
            minimum: Pair {
                native: 1,
                secondary: 2,
            },
        },
        Action::Swap {
            input: Input::Secondary,
            amount: 100,
            min_out: 30,
            deadline: 99,
        },
    ];
    for action in actions {
        let tx = Transaction {
            sender: key.public.0,
            nonce: 0,
            fee_cap: 5,
            tip: 1,
            body: TxBody::Pool(action),
        };
        let signature = key.sign(&tx.signing_bytes(&chain)).0;
        let signed = SignedTransaction { tx, signature };
        let mut bytes = vec![];
        signed.tx.body.encode(&mut bytes);
        assert_eq!(bytes[0], 9);
        for end in 0..bytes.len() {
            assert!(TxBody::decode(&bytes[..end]).is_err());
        }
        for index in 1..bytes.len() {
            let mut altered = bytes.clone();
            altered[index] ^= 1;
            if let Ok((body, used)) = TxBody::decode(&altered) {
                if used == bytes.len() {
                    let mut other = signed.clone();
                    other.tx.body = body;
                    assert!(!other.verify(&chain));
                }
            }
        }
        if matches!(action, Action::Swap { .. }) {
            bytes[2] = 2;
            assert!(TxBody::decode(&bytes).is_err());
        }
        bytes[1] = 3;
        assert!(TxBody::decode(&bytes).is_err());
    }
}

#[test]
fn v8_requires_the_exact_release_and_preserves_funded_pool_state() {
    let mut sm = parent(upgrades::v7_release());
    sm.migrate_for_block(101).unwrap();
    sm.apply_transaction(&sign(&sm, 0, deposit(10_000)), sm.tx_context(101))
        .unwrap();
    let release = upgrades::v8_release();
    let proposal = submit(
        &mut sm,
        0,
        102,
        TxBody::ProposeUpgrade {
            version: 8,
            release,
            first: 121,
        },
    )
    .unwrap();
    for i in 0..3 {
        submit(&mut sm, i, 103, TxBody::UpgradeReady { proposal }).unwrap();
    }
    sm.settle_staking(110, 7).unwrap();
    sm = restart(&sm, 110);
    sm.settle_staking(120, 7).unwrap();
    let mut replay = restart(&sm, 120);
    let mut wrong = sm.clone();
    wrong.upgrades.proposals.get_mut(&proposal).unwrap().release = [42; 32];
    assert!(!wrong.supports_height(121));
    let before = wrong.export_snapshot();
    assert_eq!(
        wrong.migrate_for_block(121),
        Err(CoreError::UpgradeRequired {
            height: 121,
            version: 8
        })
    );
    assert_eq!(wrong.export_snapshot(), before);
    let mut expected = sm.export_snapshot();
    expected.upgrades.proposals.clear();
    expected.upgrades.votes.clear();
    expected.upgrades.scheduled = None;
    expected.upgrades.v8 = Some(upgrades::Approval {
        proposal,
        first: 121,
        release,
    });
    assert!(sm.supports_height(121));
    sm.migrate_for_block(121).unwrap();
    assert_eq!(sm.export_snapshot(), expected);
    replay.migrate_for_block(121).unwrap();
    assert_eq!(restart(&replay, 121).state_root(), sm.state_root());
    let swap = sign(
        &sm,
        0,
        Action::Swap {
            input: Input::Native,
            amount: 100,
            min_out: 90,
            deadline: 122,
        },
    );
    sm.apply_transaction(&swap, sm.tx_context(122)).unwrap();
    sm.settle_staking(130, 8).unwrap();
    assert_eq!(restart(&sm, 130).upgrades.v8, expected.upgrades.v8);
}
