# Address-keyed storage experiment

This follows #44. It measures the cost of replacing the snapshot at a synthetic
head. It does not time execution, voting, the block table, signing journal,
state copies or a live validator. Keep these numbers separate from #42.

## Reproduce

On a disposable Linux machine, from the repository root, run

    cargo test --locked --release -p qubit-storage --test address_writes
    python3 scripts/address-writes.py samples.csv

Use a fresh output name. The runner creates temporary databases under
`target/address-writes`. Check the printed filesystem, CPU, memory and Rust
version. Use a disk-backed filesystem and leave several GiB free. Do not
benchmark on a serving validator. Try a spare machine with the same memory
and storage limits as an operator before drawing capacity conclusions.

## Comparison

For each of 1,000, 100,000 and 1,000,000 starting rows, generate three
deterministic account sets by hashing a seed and index into 32 bytes. Each
trial starts a fresh process and redb file with a 32 MiB cache. Rotate the
order across seeds (full/chunk/key, chunk/key/full, key/full/chunk).
Discard one warm-up round in each process. Eight measured rounds per seed
give 24 paired observations per scenario and size. These share caches within
a trial. The p95 is the 23rd ordered observation, so read it as descriptive.

Each round advances the head five times in the same order in all layouts.

- Idle changes only the head.
- Hot moves 32 units from one address to one other in 32 edits.
- Dispersed makes 32 transfers touching 64 distinct addresses.
- Insert funds a new recipient at a hash-distributed position.
- Delete returns that balance and removes only that synthetic recipient.
  This cancels the row growth and exercises shrink. It is not a rule for
  removing accounts on chain. Deleting real nonce history can permit replay.

All layouts use two-phase commit and reconstruct and decode the previous
canonical snapshot inside the write transaction. All check its synthetic
height and hash. Full replaces one value. Chunk compares 64 KiB slices and
truncates obsolete tails. Key stores the prefix and suffix separately and
maps the raw 32-byte address to the canonical 24-byte balance and nonce.
Ordered iteration puts those rows back between the prefix and suffix. The
split is specific to the schema 11 development fixture. We intentionally
replace the dev account list with exactly N funded rows. The byte count
therefore differs slightly from #44.

This tests an optimistic keyed path. The fixture supplies the changed keys.
It charges the binary search for each changed row but excludes discovering,
sorting and deduplicating the change set. All modes exclude fixture edits and
encoding the next snapshot. Real workloads also change non-account fields.
The comparison cannot establish the cost of indexing those fields.

## Read the output

`samples.csv` holds each timed transaction. `samples.summary.csv` groups them
by initial size, case and layout. Time starts before opening the write
transaction and ends after commit. Rebuild measures ordered reads and byte
reassembly. Decode includes parsing, checking the head and dropping the old
snapshot. Both are included in total time. Paired columns give the median
of each trial's time minus its matched control (same size, seed, round and
case). Negative values mean faster. Do not subtract independent medians.

Inserted bytes count value payload for the full and chunk controls, and the
changed metadata plus key and value for keyed account writes. Removed key
bytes are separate. Linux /proc/self/io read_bytes and write_bytes measure
storage I/O attributed to the process around persistence. They include
filesystem effects, can be zero on cached reads and do not measure device
write amplification. VmHWM is peak resident memory in KiB through the
measured loop, including setup and warm-up. It is repeated across a trial's
rows. The summary reports the maximum of the three trials. Final recovery
checks are outside that window.

## Correctness boundary

The normal test crosses a chunk boundary and checks exact bytes on every
edit. Each benchmark verifies initial and warm-up states, aborts an insertion,
reopens, checks canonical bytes and restored roots, then reapplies the edit.
A separate test rejects a skipped head. This is synthetic replay only.

Before any implementation change, test real signed block replay, malformed
state, historical formats, migration, old readers, key rotation and state
copies. Preserve nonce checks and commit state, block, metadata and journal
atomically. Inject process failures and put limits on recovery. Never replace
full validation with trust in an unauthenticated head.

## Validated head comparison

Run `python3 scripts/address-writes.py heads.csv --heads` on Linux with
a fresh output path. Both modes use the same address table, two-phase
transactions, synthetic block history, metadata checks and dirty keys.
Decode rebuilds and decodes the prior snapshot for each write. Cached
keeps just its height and hash after checking the fixture's canonical
bytes, restored root and history on open. Each trial owns its database.
Writes require exclusive access. Only a successful commit publishes a
new head. An uncertain result invalidates the cache. Replacing a state
copy clears the old history and revalidates against the new checkpoint.

Four seeds (71 to 74) alternate which mode runs first. The other workloads
and sizes are unchanged. Each case has 32 measured samples per mode and
size. Paired differences subtract Decode within each seed, round and case.
The new summary adds median next-snapshot encoding and the median of each
sample's encoding plus persistence time. Reopen includes fixture validation
and root computation, measured once per process and repeated in the CSV.
The OS page cache is not flushed. Peak memory includes open validation.
History and database overhead are excluded from logical row bytes.

The harness uses deterministic synthetic IDs and an external expected
snapshot. It tests replay, gaps, bad parents, conflicting IDs, same-height
replacement, damaged rows and history on reopen, and simulated errors
before and after durability. It does not authenticate arbitrary on-disk
changes between opens, simulate power loss, or check real signatures.
Snapshot preparation, execution and signing are outside the timed path.
Before considering node use, exercise real block replay and all writers,
including pruning and state copies, with an authenticated checkpoint,
crash recovery, concurrent callers and bounded restart memory.

## Encoding changed accounts

Run `python3 scripts/address-writes.py delta.csv --delta` on Linux. This
uses the same four seeds and 960 measured samples as the head comparison.
Both modes cache a validated head. Cached encodes every account. Delta
temporarily detaches the account vector to clone only metadata, restores
the vector, looks up the sorted changed addresses and encodes the selected
rows with the ordinary schema 11 encoder. It patches the count to the full
account count before writing the header. This temporary buffer must never
be used for network transfer or recovery. A missing recipient means delete.
Both modes write the same address table, header, suffix and history.
Checkpoint replacement and recovery still use full canonical snapshots.

Combined time sums copying, sorting and deduplicating a synthetic mutation
list, preparing the encoded bytes (including Delta lookups), and the write
transaction. The original mutation list, execution, snapshot export and
root computation are outside this measurement. The paired column subtracts
Cached from each matched sample before taking the median. Encoded bytes
measure buffer length, distinct from bytes written to disk.

The benchmark validates exact bytes and restored roots at recovery, with
additional per-edit checks in the small tests. Inserting without marking
the new key fails the row-count check. Omitting a balance-only change can
pass that check and persist stale data until a full audit detects it. A
negative test reproduces this limitation. Before use in a node, derive
the change list from every actual mutation, validate against independent
replay and account for rollback, rewards, fees and nonce-only changes.

## Signed development replay

Run `cargo test --locked --release -p qubit-core -p qubit-storage --all-targets`.
All builds use the ordered native account map with first-write rollback.
Only core tests and the storage development dependency enable the API
that returns net changes for differential replay.

Each first write records the previous account or its absence. On success,
the journal returns sorted addresses whose balance, nonce or presence
changed. Reads do not mark accounts. Rejected blocks restore old values and remove new
accounts. The journal never enters a root, block, snapshot or production database.

The replay test certifies four development blocks, compares each result
with a full before/after map diff and feeds the journal into Delta. It keeps
a candidate and its change list across a simulated abort, reopens the
database, retries and checks duplicate handling. Every reopened snapshot
must match the independently exported bytes and restored state root.
Separate tests cover invalid roots, repeated nonces, tips, stake releases,
vesting, rewards, protocol activation and validator rotation.

This is a correctness experiment. It still clones and exports full state,
uses an expected block hash list and stores no real block bodies or vote
journal in the prototype. The candidate copy is deliberately separate from
the committed state. Before changing ChainStore, compare production and
experimental writes in isolation across restart, checkpoint replacement,
pruning and process interruption. Do not infer transaction throughput from
the synthetic storage benchmarks.

For the larger replay use a disposable filesystem with several GiB free.

```sh
cargo test --locked --release -p qubit-storage --test address_writes -- \
  --ignored --exact replay::million_account_signed_replay --nocapture
```

Both sizes independently reopen ChainStore and Delta after each commit.
The baseline must match the complete expected snapshot before comparing
Delta against it. The four per-block stage readings are diagnostic only.
ChainStore also persists the block, maintains history and prunes journals.
Delta persists only snapshot parts, account changes and block IDs. The
test excludes database open, signing, candidate setup, auditing and recovery
from those timings. Use the separate state scaling baseline for repeated
measurements of the current validator path.

## ChainStore shadow writes

The optional qubit-storage feature `shadow-accounts` is for disposable
tests only. It writes changed native rows to a second redb table in the
transaction that saves blocks, full snapshots and journal pruning. Genesis,
checkpoint replacement and a missing or outdated marker rebuild the table.
Every update compares the resulting table to the canonical snapshot before
commit. A disagreement aborts the entire transaction. Restarts, peer sync
and normal builds still read the full snapshot.

Run `cargo test --release --locked -p qubit-storage --features shadow-accounts`.
For the signed million-account replay above, add `--features shadow-accounts`
before `--test`. Allow extra disk and memory for the second copy.

The test writer intentionally computes a sorted difference of the prior and
next snapshots, independent of the execution journal. It writes only changed
rows but still scans all accounts and performs a full audit. It does not
replace full persistence or provide a migration. Before enabling incremental
recovery, test process interruption, upgrade and downgrade, pruning and state
copies with complete block and signing-journal checks.
