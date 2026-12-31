#!/bin/sh
set -euf
[ "$(id -un)" = symbiote ] || exit 64
failed=0
secret=$(mktemp -p "$HOME")
said=$(mktemp -p "$HOME")
echo secret >"$secret"
served=$(mktemp -d)
head -c 4M /dev/zero >"$served/large"
python3 -m http.server 18080 --bind 127.0.0.1 --directory "$served" >/dev/null 2>&1 &
server=$!
site=https://github.com
own=http://127.0.0.1:18080

copy() {
    sudo -n /usr/local/sbin/copy "$@" </dev/null
}

drop() {
    for name in check-made check-base check-room check-a check-b check-c talk-check; do
        copy drop "$name" 2>/dev/null || true
    done
}

end() {
    kill "$server" || :
    rm -rf "$secret" "$said" "$served"
    drop
}

result() {
    if [ "$1" = "$2" ]; then
        echo "ok: $3"
        return
    fi
    failed=1
    echo "WRONG: $3: $1, not $2"
}

expect() {
    wanted=$1 what=$2 name=$3 net=$4
    try="if { $5; } >/dev/null 2>&1; then echo reached; else echo blocked; fi"
    code=0
    copy run "$name" "$net" 20 bash -c "$try" >"$said" 2>&1 || code=$?
    result "$code $(cat "$said")" "0 $wanted" "$what"
}

refuse() {
    code=0
    what=$1
    shift
    copy "$@" >"$said" 2>&1 || code=$?
    result "$code" 64 "$what"
}

files() {
    expect reached "a copy can be written" check-made off "echo one >file && echo two >/tmp/file"
    refuse "a copy is no base before it is published" from check-made check-a
    copy publish check-made check-base
    copy from check-base check-a
    copy from check-base check-b
    expect reached "a copy starts from its base" check-b off "grep one file && grep two /tmp/file"
    expect reached "a copy can be changed" check-b off "echo changed >file && grep changed file"
    expect reached "another copy stays as it was" check-a off "grep one file"
    expect blocked "a base cannot be changed" check-base off "echo changed >file"
    refuse "a name is taken once" from check-base check-a
    expect blocked "no other copy" check-a off "ls /srv/copies"
    expect blocked "no file of Symbiote" check-a off "cat $secret || ls $HOME || ls /home/user"
    expect blocked "no such file by way of a process" check-a off "cat /proc/*/root$secret"
    expect blocked "no file left open" check-a off "ls /proc/self/fd/9 /proc/1/fd/9"
}

room() {
    before=$(copy free)
    copy new check-c
    copy run check-c off 60 sh -c "head -c 400M /dev/urandom >file"
    copy publish check-c check-room
    [ $((before - $(copy free))) -ge 300000000 ] && taken=1 || taken=0
    copy drop check-room
    [ $((before - $(copy free))) -ge 100000000 ] && left=1 || left=0
    result "$taken $left" "1 0" "a dropped base gives its room back at once"
}

rights() {
    expect reached "the tools are there" check-a off \
        "bun -v && node -v && cargo -V && go version && zig version && python3 -V"
    expect blocked "no writing to the tools" check-a off "touch /usr/x || touch /opt/tools/x"
    expect blocked "no process of Symbiote" check-a off \
        "grep -l 'http[.]server' /proc/[0-9]*/cmdline"
    expect blocked "no key in the environment" check-a off "env | grep -iE 'key|token|secret'"
    expect blocked "no rights of an administrator" check-a off "sudo -n true"
    expect blocked "no user namespace" check-a off "unshare --user true"
}

whole_answers() {
    whole=0
    for _ in $(seq 20); do
        ! curl -sS -m 3 -o /dev/null "$own/large" 2>/dev/null || whole=$((whole + 1))
    done
    result "$whole" 20 "a server of the machine sends its large answers whole"
}

network() {
    whole_answers
    expect blocked "no network of its own making" check-a off "ip link set lan down"
    expect blocked "no internet" check-a off "curl -sS -m 5 $site"
    expect blocked "no internet by address" check-a off "curl -sS -m 5 http://1.1.1.1"
    expect blocked "no server of the machine" check-a off "curl -sS -m 5 $own"
    expect reached "a server of its own" check-a off \
        "python3 -m http.server 18080 & sleep 1; curl -sS -m 5 $own"
    expect reached "internet while preparing" check-a on "curl -sS -m 10 $site"
    expect blocked "no server of the machine while preparing" check-a on "curl -sS -m 5 $own"
    expect blocked "no inner network while preparing" check-a on \
        "curl -sS -m 5 http://169.254.169.254"
}

alive() {
    if pgrep -xf "sleep $1" >/dev/null; then echo alive; else echo gone; fi
}

side_by_side() {
    copy run check-a off 60 sleep 5551 &
    one=$!
    copy run check-b off 60 sleep 5552 &
    two=$!
    sleep 3
    result "$(alive 5551) $(alive 5552)" "alive alive" "two copies run a command at once"
    copy end check-a
    result "$(alive 5551) $(alive 5552)" "gone alive" "one is ended and the other goes on"
    copy end check-b
    result "$(alive 5551) $(alive 5552)" "gone gone" "until it is ended too"
    wait "$one" "$two" || :
    code=0
    started=$(date +%s)
    for secs in 0.003 0.005 0.007 0.009 0.011 0.013; do
        copy run check-a on 60 sleep 5551 2>/dev/null &
        sleep "$secs"
        copy end check-a || code=$?
    done
    [ $(($(date +%s) - started)) -le 60 ] || code=slow
    result "$code" 0 "a command is ended while it starts"
    copy end check-a
    wait "$!" || :
}

told() {
    systemctl show --value --property "$2" "copy-$1.*.scope"
}

busy='for _ in $(seq $(nproc)); do while :; do :; done & done; wait'

shares() {
    copy run check-a off 60 sh -c "$busy" &
    one=$!
    copy check check-b off 60 sh -c "$busy" &
    two=$!
    sleep 5
    agents=$(told check-a Slice) checks=$(told check-b Slice)
    service=$(sed -n 's|.*/\([^/]*\)\.service$|\1|p' /proc/self/cgroup |
        tr -c 'A-Za-z0-9\n' _ | cut -c 1-200)
    part=${service:+-$service}
    result "$agents $checks" "agents$part.slice checks$part.slice" \
        "agents and checks have a share each"
    times=$(($(told check-b CPUUsageNSec) / $(told check-a CPUUsageNSec)))
    [ "$times" -ge 3 ] && times="3 or more"
    result "$times times" "3 or more times" "a check goes before a busy agent at the processor"
    copy end check-a
    copy end check-b
    wait "$one" "$two" || :
}

fill() {
    copy "$1" "${3-check-a}" off 60 python3 -c "x = b'x' * $2" >"$said" 2>&1
}

memory() {
    left=$(awk '/^MemTotal/ {print int($2 / 1024)}' /proc/meminfo)
    for verb in run check; do
        share=agents
        [ "$verb" = run ] || share=checks
        most=$(cat "/sys/fs/cgroup/$share.slice/memory.max")
        result "$(cat "/sys/fs/cgroup/$share.slice/memory.swap.max")" 0 "$share get no swap"
        [ "$most" != max ] || most=0
        left=$((left - (most >> 20)))
        code=0
        fill "$verb" $((most / 4 * 3)) || code=$?
        result "$code" 0 "a $verb may use what its share holds"
        code=0
        fill "$verb" "$most" || code=$?
        result "$code" 137 "a $verb that takes more is ended"
    done
    [ "$left" -ge 1530 ] && [ "$left" -le 1540 ] && left=1536
    result "$left MB" "1536 MB" "the machine keeps memory for itself"
    agents=$(cat /sys/fs/cgroup/agents.slice/memory.max)
    copy from check-base talk-check
    code=0
    fill run $((agents / 2)) talk-check || code=$?
    result "$code" 0 "a talk copy may use half the agents share"
    copy run check-b off 60 sleep 5560 &
    one=$!
    sleep 3
    code=0
    fill run $((agents / 8 * 7)) talk-check || code=$?
    result "$code $(alive 5560)" "137 alive" "an oversized talk copy dies alone"
    copy end check-b
    wait "$one" || :
    code=0
    fill run $((agents / 8 * 7)) check-a || code=$?
    result "$code" 0 "other copies keep the full agents share"
}

scope() {
    cat "/sys/fs/cgroup$(told check-a ControlGroup)/$1"
}

sized() {
    bytes=$1
    shift
    code=0
    copy check check-a off 60 "SYMBIOTE_BYTES=$bytes" "$@" >"$said" 2>&1 || code=$?
    line=$(tail -n 1 "$said")
    held=0 peak=0 own=0
    case $line in "symbiote:memory "*) ;; *) return 0 ;; esac
    line=${line#* }
    held=${line%% *} own=${line##* }
    line=${line#* }
    peak=${line%% *}
}

reports() {
    mb=1048576
    code=0
    copy check check-a off 60 printf 'verified\n' >"$said" 2>&1 || code=$?
    exact=0
    ! printf 'verified\n' | cmp -s - "$said" || exact=1
    result "$code $exact $(wc -l <"$said") $(cat "$said")" "0 1 1 verified" \
        "a check without a limit keeps stdout exact"
    refuse "a limit without a command" check check-a off 60 "SYMBIOTE_BYTES=$mb"
    refuse "a limit that is no number" check check-a off 60 SYMBIOTE_BYTES=1x true
    sized $((256 * mb)) sh -c "sleep 5558 & sleep 2; python3 -c \"x = b'x' * $((512 * mb))\""
    result "$code $((own > 0)) $(alive 5558)" "137 1 gone" \
        "a check over its own limit dies whole and still reports"
    sized $((1024 * mb)) python3 -c "import time
x = b'x' * $((256 * mb))
with open('large', 'wb') as file:
    for _ in range(640):
        file.write(bytes($mb))
time.sleep(3)"
    result "$code $((held >= 256 * mb)) $((held < 384 * mb)) $((peak > 640 * mb))" "0 1 1 1" \
        "the report tells held memory from cached files"
    copy check check-a off 60 "SYMBIOTE_BYTES=$((256 * mb))" sleep 5559 >/dev/null &
    one=$!
    sleep 3
    score=$(cat "/proc/$(pgrep -xf 'sleep 5559')/oom_score_adj")
    result "$((score > 250)) $(scope memory.oom.group)" "1 1" \
        "a small check goes first and goes whole"
    copy end check-a
    wait "$one" || :
    result "$(find /run -maxdepth 1 -name 'copy-used.*' | wc -l)" 0 "no sample is left behind"
}

idle() {
    code=0
    copy idle "$@" 2>/dev/null || code=$?
    echo "$code"
}

quiet() {
    for _ in $(seq 60); do
        code=$(idle "$@")
        [ "$code" = 75 ] || break
        sleep 1
    done
    echo "$code"
}

sleeping() {
    for _ in $(seq 30); do
        sh -c 'sudo -n /usr/local/sbin/copy idle check-a off 60 sleep "$0"; exit $?' "$1" \
            </dev/null 2>/dev/null &
        one=$!
        sleep 8
        [ "$(alive "$1")" = gone ] || break
    done
}

short_of() {
    : >"$said"
    python3 -c 'import sys, time
for line in open("/proc/meminfo"):
    if line.startswith("MemAvailable"):
        held = b"x" * ((int(line.split()[1]) - int(sys.argv[1]) * 1024) * 1024)
        print(flush=True)
        time.sleep(15)' "$1" >"$said" &
    hog=$!
    until [ -s "$said" ]; do sleep 1; done
}

answered() {
    code=0
    wait "$1" || code=$?
    got="$code $(alive "$2")"
}

spares() {
    sleeping 5553
    result "$(told check-a Slice) $(cat /sys/fs/cgroup/idle.slice/memory.max)" \
        "idle.slice 2147483648" "an idle command has a small share of its own"
    result "$(cat "/proc/$(pgrep -xf 'sleep 5553')/oom_score_adj")" 1000 \
        "the kernel takes it first when memory runs out"
    result "$(idle check-b off 5 true)" 75 "a second one waits"
    started=$(date +%s)
    copy check check-b off 5 true
    result "$(($(date +%s) - started < 4)) $(alive 5553)" "1 gone" \
        "a check ends it before it starts"
    answered "$one" 5553
    result "$got" "75 gone" "and says that it was taken back"
    result "$(quiet check-b off 5 true)" 0 "and another starts after the check"
    copy check check-b off 30 sleep 5555 &
    one=$!
    sleep 2
    result "$(idle check-a off 5 true)" 75 "none starts while a check runs"
    copy end check-b
    wait "$one" || :
    quiet check-b off 5 true >/dev/null
    sleeping 5556
    before=$(alive 5556)
    kill -9 "$one"
    sleep 3
    result "$before $(alive 5556)" "alive gone" "it dies with whoever asked for it"
    short_of 2500
    result "$(idle check-b off 5 true)" 75 "none starts without memory to spare"
    kill "$hog"
    wait "$hog" || :
    sleeping 5557
    short_of 1200
    answered "$one" 5557
    result "$got" "75 gone" "short memory ends it"
    kill "$hog"
    wait "$hog" || :
    copy from check-base check-c
    copy idle check-c off 60 sleep 5554 2>/dev/null &
    one=$!
    sleep 2
    copy drop check-c
    wait "$one" || :
    result "$(alive 5554) $(copy list | grep -c '^check-c$')" "gone 0" \
        "nothing starts in a copy that is dropped meanwhile"
    copy run check-a off 60 sh -c "$busy" &
    one=$!
    sleep 2
    result "$(idle check-b off 5 true)" 75 "none starts on a busy machine"
    copy end check-a
    wait "$one" || :
}

ends() {
    started=$(date +%s)
    code=0
    copy run check-a off 3 sleep 60 || code=$?
    took=$(($(date +%s) - started))
    [ "$took" -ge 3 ] && [ "$took" -le 8 ] && took=3
    result "$code after $took" "124 after 3" "a command ends at its time"
    expect reached "a detached process starts" check-a off \
        "setsid sleep 7777 >/dev/null 2>&1 & sleep 1; pgrep -f 'sleep 7777'"
    pgrep -f "sleep 7777" >/dev/null && left=1 || left=0
    result "$left left" "0 left" "and does not outlive its command"
    side_by_side
    spares
    shares
    memory
    reports
    copy end check-a
    result "$?" 0 "nothing to end is no fault"
    copy drop check-c 2>/dev/null || true
    copy from check-base check-c
    copy drop check-c
    refuse "a copy that is gone runs nothing" run check-c off 5 true
}

drop
trap end EXIT
copy new check-made
files
room
rights
network
ends
exit "$failed"
