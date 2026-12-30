//! Five real engines, four nearby and one remote. All delays are virtual one-way ms.
use super::sim::*;
use super::*;
use qubit_core::{protocol::ProtocolSchedule, StakingParams};

const REMOTE: usize = 4;

fn network(delay: Delay, epoch_blocks: u64) -> Sim {
    let set = ValidatorSetKeys::dev_derived_n(5);
    let initial = StateMachine::new(set.clone())
        .with_protocol_schedule(ProtocolSchedule::new(vec![(0, STAKING_VERSION)]).unwrap())
        .with_staking_params(StakingParams {
            epoch_blocks,
            ..StakingParams::MAINLINE
        });
    let (state, genesis) = qubit_core::genesis::genesis_on(initial, &[]);
    let engines = (0..5)
        .map(|id| {
            let mut engine = ConsensusEngine::with_genesis(
                id,
                state.clone(),
                &genesis,
                keys::dev_validator_keypair(id),
                set.clone(),
            );
            engine.set_min_block_ticks(3);
            engine
        })
        .collect();
    let mut sim = Sim::from_engines(
        42,
        NetConfig {
            min_delay_ms: 1,
            max_delay_ms: 2,
            ..NetConfig::default()
        },
        engines,
    );
    sim.extra_delay = Some(delay);
    sim.finalized_first = true;
    sim.start();
    sim
}

fn run(delay: Delay, blocks: u64) -> Participation {
    let mut sim = network(delay, 1000);
    assert!(sim.run_while(blocks * 12_000, |s| s.min_finalized_height() >= blocks));
    sim.assert_safe();
    for engine in &sim.engines {
        let p = engine.participation();
        let missed = p.omitted_after_vote + p.omitted_before_vote + p.omitted_other_vote;
        assert_eq!(p.included + missed, engine.finalized_height() - 1);
        let recorded = engine
            .state()
            .registry()
            .get(&engine.own_key)
            .unwrap()
            .missed_blocks;
        assert_eq!(missed, u64::from(recorded));
    }
    sim.engines[REMOTE].participation()
}

fn regional(from: usize, to: usize, _: &Payload) -> u64 {
    if from == REMOTE || to == REMOTE {
        12
    } else {
        0
    }
}

#[test]
fn latency_profiles() {
    let local = run(|_, _, _| 0, 12);
    let remote = run(regional, 12);
    eprintln!("local={local:?} regional={remote:?}");
    assert_eq!(local.included, 11);
    assert_eq!(remote.included, 11);
    assert!(remote.late_votes_accepted > 0);
}

#[test]
fn intermittent_vote_delay() {
    let p = run(
        |from, to, payload| {
            let delayed = to == REMOTE
                && matches!(payload,
                Payload::Consensus(ConsensusMessage::Vote(v)) if v.vote.height % 4 == 0);
            regional(from, to, payload) + if delayed { 50 } else { 0 }
        },
        25,
    );
    eprintln!("intermittent={p:?}");
    assert!(p.included > 0 && p.omitted_before_vote > 0);
}

#[test]
fn finalized_before_remote_precommit() {
    let p = run(
        |from, to, payload| {
            if to == REMOTE && matches!(payload, Payload::Consensus(ConsensusMessage::Vote(_))) {
                100
            } else {
                regional(from, to, payload)
            }
        },
        12,
    );
    eprintln!("finality first={p:?}");
    assert!(p.omitted_before_vote > 0);
    assert_eq!(p.omitted_after_vote, 0);
}

#[test]
fn precommit_arrives_after_child_proposal() {
    let p = run(
        |from, to, payload| {
            if from == REMOTE
                && matches!(payload,Payload::Consensus(ConsensusMessage::Vote(v)) if v.vote.vote_type==VoteType::Precommit)
            {
                6500
            } else {
                regional(from, to, payload)
            }
        },
        12,
    );
    eprintln!("delayed outgoing={p:?}");
    assert!(p.omitted_after_vote > 0);
}

#[test]
fn skip_cross_epoch_commit() {
    let mut sim = network(regional, 5);
    assert!(sim.run_while(100_000, |s| s.min_finalized_height() >= 7));
    sim.assert_safe();
    for engine in &sim.engines {
        let p = engine.participation();
        assert_eq!(
            p.included + p.omitted_after_vote + p.omitted_other_vote + p.omitted_before_vote,
            5
        );
    }
}

#[test]
#[ignore = "long regional latency experiment"]
fn regional_epoch() {
    let mut sim = network(regional, 1000);
    assert!(sim.run_while(12_000_000, |s| s.min_finalized_height() >= 1000));
    sim.assert_safe();
    for (seat, engine) in sim.engines.iter().enumerate() {
        let p = engine.participation();
        eprintln!("seat={seat} {p:?}");
        assert_eq!(
            p.included + p.omitted_after_vote + p.omitted_before_vote + p.omitted_other_vote,
            999
        );
    }
}
