# Validator participation diagnostics

For a validator at height H, the staking registry uses the parent commit
carried by H+1. The first certificate seen at H may have fewer signatures.
A node can accept more precommits after finalizing H. The next proposer
decides which eligible signatures make it into the child.

## Inspect a validator

Read the existing local /metrics endpoint and filter for
`qubit_participation_`. Each counter below has that prefix and ends in
`_total`. The first four outcomes are mutually exclusive per measured height.

| Counter | Local observation |
| --- | --- |
| included | The parent's seat appears in the child's parent commit. |
| omitted_before_vote | The seat is absent and the observer saw no local precommit before finality. |
| omitted_after_vote | The seat is absent despite a local precommit matching the committed round and block. |
| omitted_other_vote | The seat is absent and the last local precommit was nil or differed in round or hash. |
| late_votes_accepted | Additional valid precommits absorbed after local finality. Counts votes across seats, separately from local participation. |

Counters restart with the engine. Verified history replay and checkpoint
adoption clear pending observations. Count only consecutive observed heights
with a local parent seat and a nonempty parent commit in the same staking
window. Exclude epoch transitions. Compare deltas over matching height ranges.
The last observed height remains pending until its child finalizes.

For a short capture set `QBT_LOG=info,qubit_participation=debug` on the
instrumented node. Use `trace` for individual peer precommits. Local elapsed
times are monotonic microseconds. Compare durations within one process.
Use height and round to join across nodes. The finalization source is local
quorum or externally supplied finality. Signing alone does not prove delivery.
A nonmatching last vote leaves earlier rounds unresolved.

## Compare with a recorder

1. Record the chain ID, node version, validator ID, epoch and block range.
   Mark restarts and sync gaps.
2. For each parent H, compare the logged outcome to the validator's presence
   in H+1's `last_commit_precommits`. Keep H's own `commit_precommits` separate.
   A signature count alone cannot identify a missing signer.
3. Group omissions by source, round and child proposer. Compare with the
   proposer's late arrivals at H where available. Report unknowns separately.
   Share only the relevant sanitized rows.

## Reproduce locally

```sh
cargo test --release --locked -p qubit-consensus sim_latency -- --nocapture
cargo test --release --locked -p qubit-consensus regional_epoch -- --ignored --nocapture
```

The tests run five equal-weight development validators under the staking
protocol with seed 42. Each link takes 1–2 ms each way. The regional profile
adds 12 ms each way to the fifth validator (26–28 ms round trip). The tests
use 2-second ticks, a three-tick minimum and finalized-first dispatch.
The 1,000-block run has 999 measurable parents.

Stress cases delay inbound votes on every fourth height by an extra 50 ms,
set inbound votes to 100 ms above baseline, or set outbound precommits to
6,500 ms above baseline. These deliberately isolate ordering effects.
The simulation omits disk stalls, real transport queues, retransmission and
host scheduling. Its virtual delays are independent of log wall time.
No telemetry changes consensus, block encoding, staking or upgrade rules.
