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
| catch_up_deferred | One-block maintenance gaps given one pass for gossip. |
| catch_up_blocks | Sequential blocks applied through verified catch-up, including recovery. |
| catch_up_included | Caught-up parents whose local seat appears in the next eligible commit. |
| catch_up_omitted | Caught-up parents whose local seat is missing from that commit. |

Counters restart with the engine. A checkpoint jump clears pending observations.
Contiguous verified catch-up carries them forward. Count only consecutive observed heights
with a local parent seat and a nonempty parent commit in the same staking
window. Exclude epoch transitions. Compare deltas over matching height ranges.
The last observed height remains pending until its child finalizes.

For a short capture set `QBT_LOG=info,qubit_participation=debug` on the
instrumented node. Use `trace` for individual peer precommits. Local elapsed
times are monotonic microseconds. Compare durations within one process.
Use height and round to join across nodes. The finalization source is local
quorum, externally supplied finality or `catch_up`. Signing alone does not prove delivery.
A nonmatching last vote leaves earlier rounds unresolved.

## One-block catch-up

During periodic maintenance, an active validator at the live height gives
gossip one pass when the highest reported tip is exactly one block ahead.
The loop keeps processing messages. The same height cannot renew the delay
on the next poll (normally about two seconds later). RPC and scheduling can
extend this interval. Startup, stalled recovery, followers, larger gaps and
ongoing catch-up batches proceed immediately. All blocks still require full
verification. The node never signs retroactively for a synced height.

The two catch-up outcomes are subsets of the ordinary outcomes. Do not add
them to the missed count. A deferred head can still arrive via RPC later.
A synced block may include a local vote, lack a local seat, cross an epoch
or still await its child. Compare matching windows and check the child
before attributing any individual miss to timing.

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
cargo test --release --locked -p qubit-consensus sim_latency -- --ignored --nocapture
cargo test --release --locked -p qubit-node --lib one_periodic_deferral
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

The paired poll tests use the same observer for immediate recovery and
one-pass grace. The short test deliberately samples the tip 8 ms after
each tick. The 500-block comparison spaces polls 2,027 ms apart so the
phase drifts. Both simulate head visibility and instant verified block
delivery from the simulator's finalized history. They check agreement,
signing safety and local omission totals against the staking registry.
The separate loopback test exercises TCP RPC and durable storage.
These profiles cannot predict an individual validator's miss rate.
