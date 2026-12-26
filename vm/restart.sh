#!/bin/sh
set -eu
[ "$(id -u)" = 0 ] || exit 64
program=$(realpath "$1")
own=$(realpath "$0")
folder=/home/symbiote/restart
unit=/etc/systemd/system/symbiote-restart.service

play() {
    sudo -iu symbiote "$program" simulate --restart "$folder"
}

if [ "${2-}" = after ]; then
    rm "$unit"
    systemctl daemon-reload
    code=0
    play >"$folder/log" 2>&1 || code=$?
    echo "exit $code after a restart at $(uptime -s)" >"$folder/result"
    exit "$code"
fi
rm -rf "$folder"
install -d -o symbiote -g symbiote "$folder"
cat >"$unit" <<UNIT
[Unit]
After=srv-copies.mount symbiote-network.service systemd-user-sessions.service
[Service]
Type=oneshot
ExecStart=/bin/sh $own $program after
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --quiet symbiote-restart.service
sync
play &
for _ in $(seq 300); do
    [ ! -e "$folder/in-command" ] || break
    sleep 1
done
sleep 8
pgrep -xf "sleep 100" >/dev/null
echo "restarting inside a command, then read $folder/result"
case ${2-} in
    hard) systemctl reboot --force --force ;;
    *) systemctl reboot ;;
esac
