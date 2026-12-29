# Opt-in Qubit testnet updates

Draft for Linux x86-64 GNU, Python 3.10+ and systemd. Qubit is unaudited and
the testnet may reset. No production signing key or channel ships in this tree.

One node build follows testnet v3 and contains the v4 through v8 migrations.
Each version still requires a separate proposal and validator readiness.
The updater skips scheduled upgrades. Distribute builds and confirm operator
health **before** signaling readiness. The updater never votes or needs a
validator key. Nodes can keep updating manually.

## Trust and initial installation

Opting in authorizes the holder of a pinned offline release key to distribute
executables that run as your node user. That user can sign as your validator.
A compromised release key could therefore compromise all subscribed nodes.
Review releases and authenticate the initial archive, sequence and release
public key independently. A checksum from the same download alone is insufficient.
Use a dedicated non-root node user on a dedicated host. Keep the existing
service, flags, keys, genesis, database and signing journal. Keep the default
node API (12400) and health port (11400) on loopback.

1. With the existing service running, extract the verified bundle to a trusted
   directory. From that directory run
   `sudo sh setup.sh qubit.service HTTPS_CHANNEL /path/to/release.pub SEQUENCE`
   using the publisher's values. For the repository service use
   `qubit-node.service`. This stages files only. The script expects new,
   root-owned paths under /opt and /etc. Do not reuse it for recovery.
2. In the existing systemd service, change only the executable path to
   `/opt/qubit/bin/qubit-node`. Preserve arguments, working directory and user.
   Confirm this binary will be the MainPID. Do not create a second node.
   Coordinate one restart at a time with sufficient remaining voting power.
   Run `sudo systemctl daemon-reload` and restart that service. Verify health,
   advancing heights, the same chain and resumed signing before continuing.
3. To opt in, run `sudo touch /etc/qubit-update/enabled` then
   `sudo systemctl enable --now qubit-update.timer`. Inspect
   `journalctl -u qubit-update.service`. To pause remove the enabled file and
   disable the timer with `sudo systemctl disable --now qubit-update.timer`.
   Let any in-progress restart finish. Timer success can mean no change.

The timer checks a static HTTPS directory. A missing entry (404) means no
update. A signed entry binds the installed and replacement SHA-256 hashes,
size, expiry, increasing release sequence, platform and testnet. The updater
uses a separate ML-DSA-65 verifier before parsing metadata. No redirects,
remote commands or remote installation scripts. The root service writes
only its managed bin directory and private temporary files. Keep the updater,
unit, verifier and public key root-controlled. Their replacement or rotation
requires manual operator action.

Validators take turns by finalized height and seat in 32-block slots. Starts
are limited to the first 12 blocks, away from epoch boundaries. Recent
certificates must show all seats and the remaining power must meet quorum.
This is a local safeguard, not a distributed lock. Delays and concurrent
outages can still disrupt progress. Missing participation can defer updates
indefinitely. Followers without a seat do not use a validator slot.

The updater preserves the previous executable, writes a pending marker,
atomically replaces the executable and asks systemd for one restart. Completion
requires a matching process, health, progress and a recent signature for an
active seat. On failure after the marker, further attempts stop. Pause the
timer and inspect the unit logs, `/opt/qubit/bin/pending.json`, installed
digest, activation history and journal. Recover forward on a compatible build.
Never restore old signing records or automatically downgrade. Resolve the
marker and installed receipt only after confirming the running version, chain
and participation. Monitor systemd's own restart policy separately.

## Release engineering

Build both executables from the same reviewed revision with a compatible
toolchain. Verify the target ABI and rehearse on disposable hosts before use.

    cargo build --release --locked -p qubit-node -p qubit-crypto
    cargo test --release --workspace --locked
    python3 scripts/rehearse-v4.py --bundle
    sh deploy/update/bundle.sh

The bootstrap archive includes both binaries, units, installer, updater and
five protocol manifests. The rehearsal uses accelerated dev epochs and keys.
Never ship a rehearsal binary. Authenticate the bootstrap archive separately.

On an offline signing machine, generate a fresh dedicated key once outside
the checkout with `qubit-release keygen SEED PUBLIC`. Keep SEED offline.
Distribute only PUBLIC. For a subsequent compatible release, use absolute paths
to the verifier, seed, previously shipped node binary and candidate.

    python3 deploy/update/publish.py --tool /path/to/qubit-release \
      --seed /offline/release.seed --prior /build/previous/qubit-node \
      --binary /build/next/qubit-node --sequence NUMBER --expires UNIX_SECONDS \
      --out /export/channel

Publish the digest-named binary first, then the PRIOR_SHA256.signed file
(3309-byte signature followed by exact JSON). Keep a valid path from every
supported predecessor, renewing expired entries as necessary. Do not sign
older code under a new sequence. Maintain accurate clocks. Release sequence
numbers are independent of on-chain protocol versions. No release host is
privileged in consensus.
