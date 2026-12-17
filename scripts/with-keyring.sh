#!/usr/bin/env bash
# 在独立的 D-Bus 会话中启动已解锁的临时密钥环，再运行给定命令。
# 仅用于 Linux 测试，不会接触用户自己的密钥环。
set -euo pipefail

if [[ ${1:-} == --inner ]]; then
  shift
  printf 'test' | gnome-keyring-daemon --unlock --components=secrets >/dev/null
  "$@"
  exit
fi

home=$(mktemp -d)
trap 'rm -rf "$home"' EXIT
export XDG_DATA_HOME=$home/data XDG_RUNTIME_DIR=$home/run
mkdir -p "$XDG_DATA_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
dbus-run-session -- "$0" --inner "$@"
