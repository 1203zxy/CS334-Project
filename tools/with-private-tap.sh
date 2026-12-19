#!/usr/bin/env bash
# 以管理员权限创建私有 TAP，并以普通用户运行设备测试。
set -euo pipefail
if [[ $# -ne 3 || $EUID -ne 0 ]]; then
    echo "用法：以工作虚拟机管理员运行 $0 普通用户名 项目绝对路径 已审核的tap_peer.py绝对路径" >&2
    exit 2
fi
account=$1
root=$(realpath "$2")
peer=$(realpath "$3")
uid=$(id -u "$account")
[[ $uid != 0 && -f "$peer" && -x "$root/scripts/selftest.sh" ]]
ns="ostdfinal-$BASHPID"
tap=finaltap
state=$(mktemp -d)
chmod 755 "$state"
# 同一目录内只保留本任务随机数据。普通用户只需要创建 go 文件的权限。
install -o "$uid" -m 700 -d "$state/signal"
result="$state/result.json"
cleanup() {
    if [[ -n ${peer_pid:-} ]]; then
        kill "$peer_pid" 2>/dev/null || true
        wait "$peer_pid" 2>/dev/null || true
    fi
    ip netns del "$ns"
    rm -rf -- "$state"
}
ip netns add "$ns"
trap cleanup EXIT
ip -n "$ns" link set lo up
ip netns exec "$ns" ip tuntap add dev "$tap" mode tap user "$uid"
ip -n "$ns" link set "$tap" up
ip netns exec "$ns" python3 "$peer" "$tap" "$result" --ready "$state/signal/go" &
peer_pid=$!
for ((attempt = 0; attempt < 100; attempt++)); do
    [[ -s "$state/result.nonce" ]] && break
    kill -0 "$peer_pid"
    sleep .05
done
ip netns exec "$ns" runuser -u "$account" -- bash -c \
    'cd -- "$1"; export PATH="$PATH:$HOME/.cargo/bin"; ulimit -u 256; ulimit -n 512; exec scripts/selftest.sh devices --tap "$2" --peer-result "$3" --peer-ready "$4"' \
    bash "$root" "$tap" "$result" "$state/signal/go"
