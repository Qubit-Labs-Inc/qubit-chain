# Opt-in Qubit testnet updates

Release candidate for Linux x86-64 GNU, Python 3.10+ and systemd. Qubit is unaudited and
the testnet may reset. The installer pins the public key fingerprint in release.sha256.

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

## Bootstrap signature and download channel

Keep the private key off the web host, CI, repository and validators. This key
authorizes code on subscribed machines. On a trusted Windows signing PC with
Rust installed, build the reviewed revision once and run in PowerShell:

    cargo build --locked --release -p qubit-crypto --bin qubit-release
    .\deploy\update\New-ReleaseKey.ps1 -Tool .\target\release\qubit-release.exe

The helper creates a new restricted directory under LOCALAPPDATA. It refuses
an existing directory. The raw 32-byte release.seed is **unencrypted**. Use an
encrypted disk and keep a separate encrypted offline backup. Only release.pub
and its SHA-256 fingerprint are public. Pin that fingerprint through an
independent trusted announcement. Do not use a validator or founder key.

Check that the reviewed node inside the bootstrap archive is the exact binary
you intend to distribute. Use the offline tool to sign the archive and its
positive integer release sequence. For the first release choose 1. Never reuse
a sequence for a different release. Distribute the expected sequence separately
so a mirror cannot replay an old bootstrap. Example with absolute paths:

    qubit-release sign-bundle /offline/release.seed /export/bootstrap.sig /build/node.tar.gz 2

Operators must verify the key fingerprint, then run a verifier built from a
trusted checkout **before extracting or running anything from the download**:

    qubit-release verify-bundle /trusted/release.pub bootstrap.sig qubit-testnet-1-linux-x86_64.tar.gz 2

Abort on nonzero exit. Pass that same verified sequence to setup.sh. Neither a
verifier inside the unverified archive nor a public key from the same channel
alone establishes trust.

On the publishing machine, use the trusted public key and a new directory:

    python3 deploy/update/channel.py stage --tool /path/to/qubit-release \
      --public /trusted/release.pub --archive /build/node.tar.gz \
      --signature /export/bootstrap.sig --sequence 2 --out /export/public

For later releases, increment the sequence and include `--feed /export/channel`
from publish.py. Include all still-supported predecessor entries. Stage verifies
the bootstrap signature and each transition, then exports only named artifacts.
Deploy **only the contents of the new public directory** atomically to a dedicated
HTTPS static origin. It includes a 404 page and no-store headers for Pages.
Do not use a redirect, SPA fallback, authentication page or HTML transformations.
No cloud API token is needed by validators. Check the preview, then the final
origin, against the verified files.

    python3 deploy/update/channel.py probe --out /export/public --url https://updates.qubitprotocol.org

The probe compares every served release byte and requires an unknown signed
entry to return 404. The static host cannot authorize code. It can withhold it.
The service checks that the installed executable matches the signed predecessor
and will skip incompatible or expired updates. Key compromise requires pausing
subscribers and separately authenticating a replacement key.

## Distribution sequences

Version 0.4.0 reserves sequence 2 for the next reviewed release. Use the
exact deployed 0.3.0 binary as the predecessor when preparing the signed feed.
Confirm the live sequence before signing. Never sign a local test candidate.

Version 0.3.0 uses sequence 1 and https://updates.qubitprotocol.org.
A synced v3 node requires manual bootstrap. There is no automatic predecessor.
For the existing publisher use the already backed-up key. Never regenerate it.
Compare the SHA-256 of release.pub against this independently authenticated
fingerprint before verifying the archive:

    f87b857e8b7d09c7b09a4c87d249c73f565514b0d623d2cb3d91551cb8bb45ba

The signed archive covers release.json and all five protocol manifests.
After signature verification, extract into an empty directory and run
`sha256sum -c release.sha256` there with the verified release.pub.
The initial installer stages the candidate only. Record the original service
definition and binary checksum before switching executables. Pause on any
health or signature failure. Never start a second copy with the same key.

For each release update the Cargo workspace version, lockfile, release.json
and changelog. Use a patch increment for fixes and a minor increment for new
pre-1.0 features. The software version, anti-replay sequence and protocol
votes advance independently. After review and promotion, build from the exact
main commit, compare the artifact with the reviewed contents, sign offline,
verify and publish the same immutable archive, bootstrap.sig, release.pub and
SHA256SUMS with release notes on a maintainer-signed vX.Y.Z tag. The Git tag
signature and ML-DSA archive signature are separate. Never sign the disposable
rehearsal files. Probe the live channel before asking operators to upgrade.

For the first Windows export, run the following from a trusted checkout on
the signing PC with a locally built tool. Supply the independently verified
archive digest. The script refuses a different public key, wrong archive hash
or existing output directory. It signs and verifies locally without uploading.

    .\deploy\update\Sign-Bootstrap.ps1 -Tool .\target\release\qubit-release.exe -Archive C:\build\node.tar.gz -ExpectedHash REVIEWED_SHA256 -Out C:\export\v0.4.0

Use channel.py stage with the verified archive and signature before deploying.
