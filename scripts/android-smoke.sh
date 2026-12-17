#!/usr/bin/env bash
# 在已连接的模拟器上确认发布版 APK 可以启动并显示界面。
# 用法：scripts/android-smoke.sh <发布版 APK> <截图目录>
set -euo pipefail

app=io.github.wzxklm.mailaggregator
mkdir -p "$2"
adb install -r -g "$1"
adb logcat -c
adb shell am start -W -n "$app/.MainActivity"

shown=
for _ in $(seq 1 40); do
  sleep 2
  adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || continue
  if adb shell cat /sdcard/ui.xml | grep -q "Add account"; then shown=1; break; fi
done
adb exec-out screencap -p >"$2/release.png" || true
log=$(adb logcat -d -s MailAggregator:V AndroidRuntime:E DEBUG:F RustStdoutStderr:V)
if [[ -z $shown ]] || grep -qE "FATAL|init failed" <<<"$log"; then
  echo "$log" | tail -80 >&2
  echo "发布版没有正常显示界面" >&2
  exit 1
fi
echo "通过：发布版可以启动"
