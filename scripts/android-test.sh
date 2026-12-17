#!/usr/bin/env bash
# 在已连接的模拟器上验证后台任务与界面共用核心。
# 用法：scripts/android-test.sh <调试版 APK>
set -euo pipefail

app=io.github.wzxklm.mailaggregator

expect() {
  for _ in $(seq 1 90); do
    if adb logcat -d -s MailAggregator:I | grep -q "SELF_TEST failed"; then break; fi
    if adb logcat -d -s MailAggregator:I | grep -qF "SELF_TEST ok $1"; then
      echo "通过：$1"
      return 0
    fi
    sleep 1
  done
  echo "未出现：$1" >&2
  adb logcat -d -s MailAggregator:V AndroidRuntime:E DEBUG:F WM-WorkerWrapper:V chromium:V | tail -80 >&2
  exit 1
}

run_worker() {
  adb shell am broadcast --include-stopped-packages -n "$app/.SelfTestReceiver" >/dev/null
}

adb install -r "$1"
adb logcat -c

# 1. 从未打开过界面时，后台任务可以独立运行并创建主密钥。
run_worker
expect "worker count=1"
if adb shell dumpsys activity activities | grep -q "$app/.MainActivity"; then
  echo "此时不应存在 Activity" >&2
  exit 1
fi

# 2. 同一进程随后正常打开界面，且能解密后台写入的数据。
pid=$(adb shell pidof "$app")
adb shell am start -W -n "$app/.MainActivity"
expect "ui count=2"
[[ $(adb shell pidof "$app") == "$pid" ]] || { echo "进程已重启，未验证共用" >&2; exit 1; }

# 3. 进程被杀后，全新的后台进程仍能解密。
adb shell am force-stop "$app"
run_worker
expect "worker count=3"

# 4. 界面存在时，后台任务与它共用核心。
adb shell am start -W -n "$app/.MainActivity"
expect "ui count=4"
run_worker
expect "worker count=5"
