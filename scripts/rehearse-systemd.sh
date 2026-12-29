#!/usr/bin/env bash
# Destructive fixture for an ephemeral GitHub-hosted VM only.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted ]]
for path in /opt/qubit /etc/qubit-update /etc/systemd/system/qubit{,-update}.service; do
    [[ ! -e $path ]]
done
root=$PWD
work=$(mktemp -d)
old=$work/old
mkdir "$old"
git archive 6b133272b9160236a172620eefeb6a7523ec34d4 | tar -xC "$old"
cargo build --locked --release --manifest-path "$old/Cargo.toml" --target-dir "$old/target" -p qubit-node
cd "$work"
tar -xzf "$root/target/qubit-testnet-1-linux-x86_64.tar.gz"
mv qubit-node candidate
cp "$old/target/release/qubit-node" qubit-node
./qubit-release keygen seed release.pub
channel=https://127.0.0.1:18443
# The real pin must reject an unrelated test key before any installation.
sudo useradd -m qubitlab
sudo install -m755 qubit-node /usr/local/bin/qubit-old
for i in 0 1 2 3; do
    peers=()
    for j in 0 1 2 3; do
        if [[ $i != "$j" ]]; then peers+=("127.0.0.1:940$j"); fi
    done
    unit=peer$i
    if [[ $i == 0 ]]; then unit=qubit; fi
    sudo tee "/etc/systemd/system/$unit.service" >/dev/null <<UNIT
[Service]
User=qubitlab
WorkingDirectory=/home/qubitlab
ExecStart=/usr/local/bin/qubit-old --dev-keys --id $i --data-dir data$i --listen 127.0.0.1:940$i --peers $(IFS=,; echo "${peers[*]}") --staking-from 1 --epoch-blocks 1000 --min-block-seconds 2
UNIT
done
sudo systemctl daemon-reload
trap 'sudo journalctl -u qubit-update -u qubit -n 60 --no-pager; sudo systemctl stop qubit-update.timer qubit peer1 peer2 peer3 || true' EXIT
sudo systemctl start qubit peer1 peer2 peer3
status() { curl -fsS http://127.0.0.1:12400/v1/status; }
curl -fsS --retry 20 --retry-all-errors --retry-delay 1 http://127.0.0.1:12400/v1/status
dev=$(status | jq -er .chain_id)
[[ $dev =~ ^[a-f0-9]{64}$ ]]
if sudo sh setup.sh qubit.service "$channel" release.pub 1; then exit 1; fi
[[ ! -e /opt/qubit ]]
# Substitute only disposable trust anchors in this extracted copy.
sha256sum release.pub >release.sha256
cp "$root/deploy/update/Sign-Bootstrap.ps1" .
mv seed release.seed
archive="$root/target/qubit-testnet-1-linux-x86_64.tar.gz"
pwsh -NoProfile -File ./Sign-Bootstrap.ps1 -Tool "$work/qubit-release" -Archive "$archive" \
    -ExpectedHash "$(sha256sum "$archive" | cut -d' ' -f1)" -KeyDirectory "$work" -Out "$work/export"
(cd export && sha256sum -c SHA256SUMS && test ! -e release.seed)
sed -i "s/^CHAIN = .*/CHAIN = \"$dev\"/" updater.py
cp "$root/deploy/update/publish.py" .
python3 publish.py --tool "$work/qubit-release" --seed release.seed --prior qubit-node --binary candidate \
    --sequence 2 --expires "$(($(date +%s)+1800))" --out feed
openssl req -x509 -newkey rsa:2048 -nodes -keyout tls.key -out tls.crt -days 1 \
    -subj /CN=localhost -addext 'subjectAltName=IP:127.0.0.1' 2>/dev/null
python3 - <<'PY' &
import http.server, ssl, os
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain("tls.crt", "tls.key")
os.chdir("feed")
server = http.server.ThreadingHTTPServer(("127.0.0.1", 18443), http.server.SimpleHTTPRequestHandler)
server.socket = ctx.wrap_socket(server.socket, server_side=True)
server.serve_forever()
PY
sudo sh setup.sh qubit.service "$channel" release.pub 1
sudo install -m644 tls.crt /etc/qubit-update/
sudo mkdir /etc/systemd/system/qubit-update.service.d
printf '[Service]\nEnvironment=SSL_CERT_FILE=/etc/qubit-update/tls.crt\n' | sudo tee /etc/systemd/system/qubit-update.service.d/test.conf
sudo sed -i 's|/usr/local/bin/qubit-old|/opt/qubit/bin/qubit-node|' /etc/systemd/system/qubit.service
sudo systemctl daemon-reload
sudo systemctl restart qubit
pid=$(systemctl show --value -p MainPID qubit)
if [[ ${1:-} == failure ]]; then
    # Fail only the next restart, after the updater writes the pending receipt.
    sudo mkdir /etc/systemd/system/qubit.service.d
    printf '[Service]\nExecStartPre=/bin/false\n' | sudo tee /etc/systemd/system/qubit.service.d/fail.conf
    sudo systemctl daemon-reload
fi
sudo touch /etc/qubit-update/enabled
sudo systemctl start qubit-update.timer
systemctl is-active qubit-update.timer
# Trigger at the start of a real validator slot, even if polling missed it.
for _ in {1..360}; do
    if jq -e '.sequence == 2' /opt/qubit/bin/installed.json >/dev/null; then break; fi
    if status | jq -e '(.height >= 12) and (.height % 128 == .local_seat * 32)' >/dev/null; then
        sudo systemctl start qubit-update || break
    fi
    if systemctl is-failed --quiet qubit-update; then break; fi
    sleep 1
done
sudo systemctl stop qubit-update.timer
if [[ ${1:-} == failure ]]; then
    systemctl is-failed qubit
    sudo cmp qubit-node /opt/qubit/bin/previous
    cmp candidate /opt/qubit/bin/qubit-node
    jq -e '.sequence == 1' /opt/qubit/bin/installed.json
    sudo jq -e '.sequence == 2' /opt/qubit/bin/pending.json
    if sudo systemctl start qubit-update; then exit 1; fi
    sudo journalctl -u qubit-update --no-pager | grep 'unfinished update'
    # Operator recovery goes forward with the same signing journal.
    sudo rm /etc/systemd/system/qubit.service.d/fail.conf
    sudo systemctl daemon-reload
    sudo systemctl start qubit
    for _ in {1..90}; do
        if curl -fsS http://127.0.0.1:11400/healthz | grep 'ok HEALTHY'; then
            status | jq -e --arg chain "$dev" '.chain_id==$chain and .software_version=="0.3.0"'
            echo 'PASS restart failure, latched retry and operator restart'
            exit 0
        fi
        sleep 1
    done
    exit 1
fi
jq -e '.sequence == 2' /opt/qubit/bin/installed.json
[[ ! -e /opt/qubit/bin/pending.json && $pid != "$(systemctl show --value -p MainPID qubit)" ]]
sudo cmp qubit-node /opt/qubit/bin/previous
cmp candidate /opt/qubit/bin/qubit-node
status | jq -e --arg chain "$dev" '.chain_id==$chain and .software_version=="0.3.0"'
sudo systemctl start qubit-update
echo 'PASS signed HTTPS update, restart, participation and no-update check'
