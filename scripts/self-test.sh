#!/usr/bin/env bash
# 启动应用自检两次。第二次必须能解密第一次写入的数据（count=2）。
# 用法：scripts/self-test.sh <可执行文件>
set -euo pipefail

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export MA_DATA_DIR=$work/data MA_SELF_TEST=$work/result

for run in 1 2; do
  rm -f "$MA_SELF_TEST"
  "$1" &
  pid=$!
  for _ in $(seq 1 120); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
  done
  if kill -0 "$pid" 2>/dev/null; then
    echo "自检超时" >&2
    kill "$pid" || true
    exit 1
  fi
  status=0
  wait "$pid" || status=$?
  result=$(cat "$MA_SELF_TEST" 2>/dev/null || echo "没有结果，退出码 $status")
  echo "第 $run 次：$result"
  [[ $status == 0 && $result == "SELF_TEST ok ui count=$run" ]] || exit 1
done
