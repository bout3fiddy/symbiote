#!/bin/sh
set -eu
cd "$(dirname "$0")"
copies_gb=${1:-24}
headroom_gb=20
bun=https://github.com/oven-sh/bun/releases/download/bun-v1.5.0/bun-linux-x64.zip
bun_sha=a88270d43012c3dd0bf41f1977af753851c383b179c889ae1dba822c43533b8e
node=https://nodejs.org/dist/v24.24.0/node-v24.24.0-linux-x64.tar.xz
node_sha=e18f625c59096773a08eabc889e41a9b44a265478ca3ad36441b66f8216dde17
zig=https://ziglang.org/download/0.15.2/zig-x86_64-linux-0.15.2.tar.xz
zig_sha=02aa270f183da276e5b5920b1dac44a63f1a49e55050ebde3aecc9eb82f93239

fetch() {
    curl -fsSL -o "$1" "$2"
    echo "$3  $1" | sha256sum --check --quiet
}

tools() {
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    fetch "$work/bun.zip" "$bun" "$bun_sha"
    fetch "$work/node.tar.xz" "$node" "$node_sha"
    fetch "$work/zig.tar.xz" "$zig" "$zig_sha"
    install -d /opt/tools/bin /opt/tools/node /opt/tools/zig
    tar -xJf "$work/node.tar.xz" --strip-components=1 --no-same-owner -C /opt/tools/node
    tar -xJf "$work/zig.tar.xz" --strip-components=1 --no-same-owner -C /opt/tools/zig
    unzip -qoj "$work/bun.zip" bun-linux-x64/bun -d /opt/tools/bin
    ln -sf bun /opt/tools/bin/bunx
    ln -sf ../zig/zig /opt/tools/bin/zig
    ln -sf "$(readlink -f "$(command -v uv)")" /opt/tools/bin/uv
    chmod -R a+rX /opt/tools
}

disk() {
    if [ ! -e /srv/copies.img ]; then
        free_gb=$(df --output=avail -BG /srv | tr -dc 0-9)
        [ "$free_gb" -ge $((copies_gb + headroom_gb)) ] || exit 69
        install -m 600 /dev/null /srv/copies.img
        fallocate -l "${copies_gb}G" /srv/copies.img
        mkfs.btrfs -q /srv/copies.img
    fi
    install -d -m 700 /srv/copies
    grep -q /srv/copies.img /etc/fstab || echo "/srv/copies.img /srv/copies btrfs" \
        "loop,noatime,compress=zstd:1,nosuid,nodev,nofail 0 0" >>/etc/fstab
    systemctl daemon-reload
    mountpoint -q /srv/copies || mount /srv/copies
    chmod 700 /srv/copies
}

share() {
    cat >"/etc/systemd/system/$1.slice" <<UNIT
[Slice]
MemoryMax=$2M
MemorySwapMax=0
CPUWeight=$3
TasksMax=8192
ManagedOOMMemoryPressure=kill
ManagedOOMMemoryPressureLimit=40%
UNIT
}

limits() {
    memory_mb=$(awk '/^MemTotal/ {print int($2 / 1024)}' /proc/meminfo)
    pool_mb=$((memory_mb - 1536))
    agents_mb=$((pool_mb * 2 / 5))
    [ "$agents_mb" -le 5632 ] || agents_mb=5632
    share checks $((pool_mb - agents_mb)) 400
    share agents "$agents_mb" 50
    share idle 2048 1
    command -v oomctl >/dev/null || apt-get install -yqq systemd-oomd >/dev/null
    install -d /etc/systemd/oomd.conf.d
    cat >/etc/systemd/oomd.conf.d/symbiote.conf <<'UNIT'
[OOM]
DefaultMemoryPressureDurationSec=10s
UNIT
    systemctl daemon-reload
    systemctl enable --quiet systemd-oomd.service
    systemctl restart systemd-oomd.service
    echo "user.max_user_namespaces = 0" >/etc/sysctl.d/90-symbiote.conf
    sysctl --quiet --load /etc/sysctl.d/90-symbiote.conf
    cat >/etc/sudoers.d/symbiote <<'RULE'
Defaults!/usr/local/sbin/copy !syslog, !pam_session
symbiote ALL=(root) NOPASSWD: /usr/local/sbin/copy
RULE
    chmod 440 /etc/sudoers.d/symbiote
    visudo -cqf /etc/sudoers.d/symbiote
}

network() {
    echo dummy >/etc/modules-load.d/symbiote.conf
    modprobe dummy
    cat >/etc/symbiote-network.nft <<'RULES'
table inet symbiote
delete table inet symbiote
define inner = {
    0.0.0.0/8, 10.0.0.0/8, 100.64.0.0/10, 127.0.0.0/8,
    169.254.0.0/16, 172.16.0.0/12, 192.168.0.0/16, 224.0.0.0/3
}
table inet symbiote {
    chain output {
        type filter hook output priority filter; policy accept;
        meta skuid != "agent" accept
        ct state established accept
        ip daddr 127.0.0.53 meta l4proto { tcp, udp } th dport 53 accept
        ip daddr $inner reject
        ip6 daddr != 2000::/3 reject
    }
}
RULES
    cat >/etc/systemd/system/symbiote-network.service <<'UNIT'
[Unit]
After=nss-user-lookup.target
Before=network.target
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/usr/sbin/nft -f /etc/symbiote-network.nft
[Install]
WantedBy=multi-user.target
UNIT
    systemctl daemon-reload
    systemctl enable --quiet symbiote-network.service
    systemctl restart symbiote-network.service
}

for name in symbiote agent; do
    id "$name" >/dev/null 2>&1 || useradd --create-home --shell /bin/bash "$name"
    chmod 700 "/home/$name"
done
[ -e /opt/tools/bin/zig ] || tools
install -m 755 copy /usr/local/sbin/copy
disk
network
limits
if systemctl --quiet is-active lightdm.service; then
    systemctl disable --now --quiet lightdm.service
fi
