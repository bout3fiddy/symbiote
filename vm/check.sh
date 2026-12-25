#!/bin/sh
set -euf
[ "$(id -un)" = symbiote ] || exit 64
failed=0
secret=$(mktemp -p "$HOME")
said=$(mktemp -p "$HOME")
echo secret >"$secret"
python3 -m http.server 18080 --bind 127.0.0.1 >/dev/null 2>&1 &
server=$!
site=https://github.com
own=http://127.0.0.1:18080

copy() {
    sudo -n /usr/local/sbin/copy "$@"
}

drop() {
    for name in check-a check-b; do
        copy drop "$name" 2>/dev/null || true
    done
}

end() {
    kill "$server"
    rm -f "$secret" "$said"
    drop
}

expect() {
    wanted=$1 what=$2
    shift 2
    code=0
    copy run "$1" "$2" 20 bash -c "$3" </dev/null >"$said" 2>&1 || code=$?
    [ "$code" -eq 0 ] && got=yes || got=no
    if [ "$got" = "$wanted" ]; then
        echo "ok: $what"
        return
    fi
    failed=1
    echo "WRONG: $what"
    tail -3 "$said"
}

drop
trap end EXIT
copy new check-a
expect yes "a copy can be written" check-a off "echo one >file && echo two >/tmp/file"
copy from check-a check-b
expect yes "a copy starts from its base" check-b off "grep one file && grep two /tmp/file"
expect yes "a copy can be changed" check-b off "echo changed >file"
expect yes "its base stays as it was" check-a off "grep one file"
expect yes "the tools are there" check-a off "bun -v && node -v && cargo -V && go version"
expect no "no writing to the tools" check-a off "touch /usr/x || touch /opt/tools/x"
expect no "no other copy" check-a off "ls /srv/copies"
expect no "no file of Symbiote" check-a off "cat $secret || ls $HOME || ls /home/user"
expect no "no such file by way of a process" check-a off "cat /proc/*/root$secret"
expect no "no process of Symbiote" check-a off "grep -l 'http[.]server' /proc/[0-9]*/cmdline"
expect no "no key in the environment" check-a off "env | grep -iE 'key|token|secret'"
expect no "no rights of an administrator" check-a off "sudo -n true"
expect no "no network of its own making" check-a off "ip link set lan down"
expect no "no internet" check-a off "curl -sS -m 5 $site"
expect no "no internet by address" check-a off "curl -sS -m 5 http://1.1.1.1"
expect no "no server of the machine" check-a off "curl -sS -m 5 $own"
expect yes "a server of its own" check-a off \
    "python3 -m http.server 18080 & sleep 1; curl -sS -m 5 $own"
expect yes "internet while preparing" check-a on "curl -sS -m 10 -o /dev/null $site"
expect no "no server of the machine while preparing" check-a on "curl -sS -m 5 $own"
expect no "no inner network while preparing" check-a on "curl -sS -m 5 http://169.254.169.254"
expect no "a command ends at its time" check-a off "sleep 60"
copy run check-a off 20 bash -c "setsid sleep 7777 >/dev/null 2>&1 & true" </dev/null
if pgrep -f "sleep 7777" >/dev/null; then
    failed=1
    echo "WRONG: nothing runs on after a command"
else
    echo "ok: nothing runs on after a command"
fi
exit "$failed"
