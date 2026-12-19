#!/usr/bin/env bash
# Trusted worker administrator prepares this job's TAP. The app and QEMU run unprivileged.
set -euo pipefail
[[ $EUID == 0 && ( $# == 3 || $# == 4 ) ]]
account=$1
project=$2
resources=$3
if [[ $# == 4 ]]; then
    case $4 in nginx|nginx-perf|pi-rs) ;; *) exit 2 ;; esac
fi
uid=$(id -u "$account")
[[ $uid != 0 ]]
if [[ $# == 3 ]]; then set -- "$@" nginx pi-rs; fi
ns="ostdtrial-$BASHPID"
tap=finaltap
ip netns add "$ns"
trap 'ip netns del "$ns"' EXIT
ip -n "$ns" link set lo up
ip netns exec "$ns" ip tuntap add dev "$tap" mode tap user "$uid"
ip -n "$ns" link set "$tap" address 02:00:00:00:05:01
ip -n "$ns" address add 192.0.2.1/30 dev "$tap"
ip -n "$ns" link set "$tap" up
test -z "$(ip -n "$ns" -4 route show default)"
test -z "$(ip -n "$ns" -6 route show default)"
ip netns exec "$ns" runuser -u "$account" -- bash -c '
    set -euo pipefail
    export PATH="$PATH:$HOME/.cargo/bin"
    ulimit -u 256
    ulimit -n 512
    ulimit -c 0
    cd -- "$1"
    rc=0
    tap=$2
    resources=$3
    shift 3
    for app in "$@"; do
        case "$app" in
            nginx-perf)
                OSTD_NGINX_PROFILE=formal scripts/selftest.sh apps --case nginx --tap "$tap" --resources "$resources" || rc=$?
                ;;
            *) scripts/selftest.sh apps --case "$app" --tap "$tap" --resources "$resources" || rc=$? ;;
        esac
    done
    exit "$rc"
' bash "$project" "$tap" "$resources" "${@:4}"
