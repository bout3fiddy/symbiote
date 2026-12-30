#!/bin/sh
set -eu
[ "$(id -u)" = 0 ] && [ "$#" -gt 0 ] || exit 64
watch=/usr/local/lib/symbiote/watch.py
install -Dm755 "$(dirname "$0")/watch.py" "$watch"
for unit do
    file=/etc/systemd/system/${unit%.service}.service
    command=$(grep '^ExecStart=/home/symbiote/serve ' "$file")
    mkdir -p "$file.d"
    cat >"$file.d/switch.conf" <<UNIT
[Service]
RuntimeDirectory=%N
RuntimeDirectoryMode=0700
ExecStart=
ExecStart=/usr/bin/python3 -I $watch ${command#ExecStart=}
ExecReload=/usr/bin/python3 -I $watch
TimeoutStartSec=390
UNIT
done
systemctl daemon-reload
