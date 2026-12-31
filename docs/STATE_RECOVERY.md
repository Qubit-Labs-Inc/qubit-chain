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
extra row, sorted diff, tracked commit and checkpoint installation. Each case checks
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

## Persisted comparison

With `shadow-accounts`, genesis, each new block and checkpoint replacement
write `shadow_snapshot` in the same redb transaction as the account rows,
head marker and full snapshot. Its 44-byte prefix contains ASCII QSM, a
version byte (1), the block state root and a little-endian u64 account count.
The remaining bytes use the existing snapshot codec with an empty native
account list. This retains chain ID, finalized height and hash, protocol data,
evidence and mempool. Metadata size still depends on all non-account data.

After the memory samples, `verify_shadow_snapshot` compares the record
byte-for-byte against the authoritative snapshot and block tip, then decodes
the stored record and fills it from address rows. The complete snapshot must
match in a single read transaction. The signed fixture also restores the
canonical state and checks the block root. The diagnostic cannot supply a
startup snapshot or fix a damaged database.

## Switch writers

From the candidate tree run `bash scripts/mixed-writers.sh /path/to/base`
with a separate Git checkout of the base revision. The script builds the
same driver against both versions and uses a temporary dev chain. The base
writer creates block 1. The shadow writer creates blocks 2 and 3. The base
writer advances to 4, leaving the shadow data stale. At 5 the verifier must
reject that stale record, then a normal full-snapshot commit rebuilds the
shadow. Block 6 tests the next incremental write. Each process checks future
signing records and reopens the database. This exercises storage binaries
only. Downgrade works here because both writers keep full snapshots current.

## Tracked commits and migration

The shadow memory example and the candidate mixed writer feed the execution
journal to `commit_tracked`. With a matching marker the writer binary-searches
only changed native addresses in both snapshots. It rejects duplicate,
out-of-order and unchanged keys. The independent full audit catches omitted
changes before commit. A missing or stale baseline forces a rebuild.
Snapshot export, decoding, writing and the audit still visit all accounts.
Normal node commits continue using the existing path.

Run `cargo test --release --locked -p qubit-storage --features upgrade-rehearsal --test tracked`
on disposable data. One fixture compares 14 signed commits to the sorted
diff, reopening every time and rotating state copies. A second starts from
a synthetic v9 checkpoint and crosses the v10 token fixture. It checks
schema 18 to 19, issue, transfer and restored roots. This fixture compresses
earlier epochs and does not exercise a live activation.

## Before removing per-block full writes

1. Extend parity tests to longer chains with simultaneous upgrades, pruning
   and interrupted migration across versions. Reject incomplete generations before signing if keyed rows
   ever become authoritative.
2. Measure journal and sorted diff costs under load. Test interrupted
   commits, disk exhaustion and bounded migration on validator-sized storage.
   Measure full-node peaks and sync under a 1 GiB memory limit.
3. Before making rows authoritative, prevent old binaries from opening a
   stale snapshot. Rehearse a verified offline export of the current full
   snapshot for downgrade, preserving signing records and checking the head.
   Keep periodic state copies for peer sync on every node.

## Isolated sparse persistence trial

Run the paired experiment with

```bash
cargo test --release --locked -p qubit-storage --test sparse -- --include-ignored --nocapture --test-threads=1
```

This test owns two temporary redb databases. Both use the normal cache
limit, two-phase commits, identical signed blocks, the same parent checks
and the same metadata keys. The control writes an exported snapshot. The
candidate seeds keyed native rows once and writes only journaled addresses
plus a snapshot with zero native rows. The exporter remains behind the
existing offline account-change feature. Neither layout is a node database.

Each size and workload gets six paired blocks. The first transfer block
adds recipients and the next five update them. Alternate write order and
include state export, serialization, database work and commit in the timer.
The CSV records microseconds and encoded snapshot lengths. The latter omit
blocks, row writes, table overhead and actual disk traffic. The metadata
still contains all non-native state, which can grow independently.

Abort the first candidate write and compare the previous heads. After the
sixth block, reopen both databases and compare the reconstructed snapshots
and the signed state root. Recovery still scans all rows. This trial trusts
the execution journal between recovery checks and does not detect every
missing change before committing. It omits normal history management,
validator signing records, checkpoint generation, network work and the
full audit. It measures neither validator throughput nor finality. The
ordinary node continues to persist full snapshots.

Before integration, test incomplete journals, interrupted writes, bounded
checkpoint export, downgrade refusal and recovery against a trusted tip.
Keep the full comparison as an independent oracle during those rehearsals.
