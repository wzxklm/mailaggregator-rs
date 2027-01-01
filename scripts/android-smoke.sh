#!/usr/bin/env bash
# 在已连接的模拟器上确认发布版 APK 可以启动并显示界面。
# 用法：scripts/android-smoke.sh <发布版 APK> <截图目录> [旧版 APK]
# 指定旧版时先安装它，确认可以直接覆盖安装：签名或版本号不对时系统会拒绝。
set -euo pipefail

app=io.github.wzxklm.mailaggregator
mkdir -p "$2"
if [[ -n ${3:-} ]]; then
  adb install -g "$3"
  adb shell am start -W -n "$app/.MainActivity"
  sleep 5
fi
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
