# Native account scaling

Run from the repository root on a disposable machine with enough temporary disk space.

```sh
cargo build --locked --release -p qubit-storage --example state_scaling
/usr/bin/time -v target/release/examples/state_scaling 15 1000 10000 100000 > samples.csv
```

The first argument sets measured blocks per case (1–10000, default 10).
Remaining arguments select native account counts including eight dev accounts
(8–1000000, default 1000 10000 100000). Check memory and disk headroom
before trying one million. Use one size per invocation for per-size peak RSS.
Keep the commit, rustc version, CPU, storage, memory limits and stderr with the CSV.
Check the exit status before using results.

Each size uses independent, temporary redb chains for empty blocks and one
signed transfer between existing accounts per block. The harness discards two
warmups, signs development certificates outside the timers and checks every
root and row count. It closes and reopens each database, checks head height
and hash, restores the state and compares its root. Reopen time on stderr
includes snapshot recovery and closing the reopened store, excluding the root check.

CSV timings are nanoseconds. Preview and apply each include staging and root computation.
The benchmark uses the same exclusive preview as the consensus engine. Apply also verifies the current certificate. Export constructs
a snapshot including the block hash. Commit includes encoding, previous snapshot
handling and the redb transaction. Add these four stages **per sample** if
comparing their combined cost. Clone, root and encode are standalone probes
that overlap the stages and must not be added. Snapshot size is logical encoded
bytes, not physical writes. These probes can influence cache behavior.

This is a four-validator development protocol baseline with synthetic sequential
addresses and a warm filesystem cache. It excludes networking, vote collection,
mempool load, node scheduling and later protocol features. CI medians are a
smoke check. Repeat longer runs on representative operator hardware before
choosing optimizations. Test new recipients, larger transaction batches and
epoch transitions separately before inferring production capacity.

The path-filtered CI job adds a one-million-row case and reports the median
of each per-block sum as combined_ms. It uploads raw CSV as state-scaling.
The combined time excludes signing, consensus, network and diagnostic probes.


## Account order and execution

Address ordering is lexicographic on its 32 bytes. Roots and snapshot
exports use BTreeMap iteration directly. Core tests compare the encoded
account section against the old explicit sort. Evidence still needs sorting
because its source is an unordered set.

Proposal selection, exclusive preview, evidence checks and finalized block
application move the native map into a private candidate while holding
exclusive access. The remaining state is cloned. A first write records
the old account or its absence. Dropping an uncommitted candidate restores
those rows, including on a Rust unwind. Only a fully checked finalized
block commits. The shared-reference preview retains the copy-based path
for callers without exclusive access and for differential tests.

This avoids copying all native accounts on these paths. It still hashes
the entire state, exports complete snapshots, and copies other state such
as secondary assets. ChainStore persistence and crash recovery are unchanged.
The temporary memory journal is separate from durable signing records.
