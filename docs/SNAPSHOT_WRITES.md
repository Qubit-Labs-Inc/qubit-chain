# Snapshot write comparison

Run `cargo test --locked --release -p qubit-storage --test snapshot_writes -- --include-ignored --nocapture --test-threads=1`.
Only temporary redb stores are used. The regular test exercises growth and
shrink across 64 KiB and verifies abort, reopen and exact reconstruction.

The ignored test feeds two stores the same encoded development snapshots.
Mode 0 replaces the entire value. Mode 1 compares 64 KiB chunks against
the previous bytes and replaces only differences. Both reconstruct and
decode the previous snapshot and use two-phase commit. Each pair alternates
which store goes first across rounds. Each starting size has one discarded
round followed by eight recorded rounds. Each round changes the synthetic
head, moves one unit between existing accounts, then creates a recipient near
the start of the ordered accounts. Insertions accumulate one row per round.

CSV columns are starting rows, round, case, mode, encoded bytes, payload
bytes submitted for insertion and elapsed nanoseconds. Payload excludes
redb overhead and does not measure physical device writes. Timers exclude
fixture mutation and encoding. This isolates the snapshot portion and
does not include the block table, vote journal, historical copies or
consensus. Synthetic head markers and account edits are not signed blocks.
These timings cannot be directly subtracted from the block benchmark.

A fixed offset layout can amplify sorted insertions. Evaluate that case
before choosing it over stable account keys. Production adoption requires
a separate migration design, full block and journal atomicity, bounded
restore, compatibility with history and rotation, and interrupted-process
recovery tests. No operator data should be supplied to this experiment.
