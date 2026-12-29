#!/bin/sh
# One-time bootstrap from an independently authenticated release directory.
set -eu
umask 022
[ "$(id -u)" = 0 ] && [ "$(uname -sm)" = "Linux x86_64" ]
[ "$#" = 4 ] || { echo 'setup.sh UNIT HTTPS_CHANNEL PUBLIC_KEY SEQUENCE' >&2; exit 2; }
case "$1" in qubit.service|qubit-node.service) ;; *) exit 2;; esac
case "$2" in https://?*) ;; *) exit 2;; esac
[ "$(wc -c < "$3")" -eq 1952 ]
case "$4" in ''|*[!0-9]*|0*) exit 2;; esac
expected=$(cut -d" " -f1 release.sha256)
actual=$(sha256sum < "$3")
[ "${actual%% *}" = "$expected" ] || { echo "Unexpected release key" >&2; exit 1; }
user=$(systemctl show --value -p User "$1")
case "$user" in ''|root|0) echo 'A dedicated non-root node user is required' >&2; exit 1;; esac
[ "$(id -u "$user")" != 0 ]
test ! -e /etc/qubit-update
mkdir /opt/qubit
mkdir /opt/qubit/bin /etc/qubit-update
install -m755 qubit-node /opt/qubit/bin/
install -m755 qubit-release /opt/qubit/
install -m644 updater.py /opt/qubit/
install -m644 "$3" /etc/qubit-update/release.pub
(cd /etc/qubit-update && sha256sum -c -) < release.sha256
printf '%s\n' "$1" >/etc/qubit-update/service
printf '%s\n' "$2" >/etc/qubit-update/channel
sha=$(sha256sum /opt/qubit/bin/qubit-node)
printf '{"sequence":%s,"sha256":"%s"}\n' "$4" "${sha%% *}" >/opt/qubit/bin/installed.json
install -m644 qubit-update.service qubit-update.timer /etc/systemd/system/
systemctl daemon-reload
echo 'Staged only. Follow README.md to switch the existing service and opt in.'
