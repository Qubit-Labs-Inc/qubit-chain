# Native account recovery rehearsal

Only run on disposable development chains. Full snapshots remain authoritative.
The shadow feature adds work and is off by default. Neither the example nor
the tests take a database path or a signing key.

## Repeat on Linux

```bash
set -eu
cargo test --release --locked -p qubit-storage --features shadow-accounts
echo 'shadow,accounts,phase,rss_kib,peak_kib,file_bytes'
for features in '' 'shadow-accounts'; do
  cargo build --release --locked -p qubit-storage --example recovery_memory --features "$features"
  for size in 1000 100000 1000000; do
    target/release/examples/recovery_memory "$size"
  done
done
```

The Linux unit test kills a child with SIGKILL after its first shadow insert
or after the write returns. It covers a missing table, stale marker with an
extra row, incremental commit and checkpoint installation. Each case checks
the durable head, block, snapshot, checkpoint piece presence, rows, marker
and future signing records before retry and after another reopen. The fixture
is synthetic. This tests process loss at two boundaries. Power failure and
interruption inside redb's own commit still need separate testing.

Each memory run creates a fresh process and signs five consecutive transfers
on a development chain. Idle samples follow the fifth commit with the cleared
export buffer retained. Reopen follows a clean close in the same process.
Linux VmHWM is cumulative from process start, including genesis. File length
can include unused space. These numbers exclude networking, concurrent sync,
long-term growth and the subsequent reconstruction check.

After measurement the shadow build separates native accounts from a loaded
snapshot, round-trips the remaining metadata through the codec in memory,
checks the marker, decodes the persisted rows independently and compares every
address, balance and nonce with the original. The restored state must match
the signed block root. The compact bytes are a test fixture only.

## Before removing per-block full writes

1. Persist a separately versioned metadata record and bind it to chain ID,
   height, block hash, state root and account count in the same transaction
   as rows, history and signing journal changes. Keep the existing snapshot.
2. Read both formats independently after restart. Require exact parity across
   normal blocks, upgrades, checkpoint replacement, pruning and migration
   interruption. Exercise actual old and new writers against the same fixture.
   Reject incomplete or mismatched generations before signing.
3. Compare journal-driven writes against the sorted diff. Test interrupted
   commits, disk exhaustion and bounded migration on validator-sized storage.
   Measure full-node peaks and sync under a 1 GiB memory limit.
4. Before making rows authoritative, prevent old binaries from opening a
   stale snapshot. Rehearse a verified offline export of the current full
   snapshot for downgrade, preserving signing records and checking the head.
   Keep periodic state copies for peer sync on every node.
