#!/usr/bin/env bash
# 在已连接的模拟器上验证后台任务与界面共用核心，以及后台接收新邮件。
# 需要通过 scripts/mail-servers.sh 运行，模拟器用 10.0.2.2 访问本机的测试服务器。
# 用法：scripts/mail-servers.sh scripts/android-test.sh <调试版 APK> <截图目录>
set -euo pipefail

app=io.github.wzxklm.mailaggregator
shots=$2
mkdir -p "$shots"

fail() {
  echo "$1" >&2
  shot failed
  adb logcat -d -s MailAggregator:V AndroidRuntime:E ActivityManager:W DEBUG:F WM-WorkerWrapper:V chromium:V RustStdoutStderr:V | tail -120 >&2
  adb shell run-as "$app" sh -c "'cat logs/*.log'" | tail -60 >&2 || true
  exit 1
}

shot() { adb exec-out screencap -p >"$shots/$1.png" || true; }

# 用法：wait_until <说明> <秒数> <命令...>
wait_until() {
  local name=$1 limit=$2
  shift 2
  for _ in $(seq 1 "$limit"); do
    if "$@"; then
      echo "通过：$name"
      return 0
    fi
    sleep 1
  done
  fail "未达到：$name"
}

logged() {
  local log
  log=$(adb logcat -d -s MailAggregator:I)
  if grep -q "SELF_TEST failed" <<<"$log"; then fail "自检失败"; fi
  grep -qF "SELF_TEST ok $1" <<<"$log"
}

expect() { wait_until "$1" 90 logged "$1"; }

broadcast() {
  adb shell am broadcast --include-stopped-packages -n "$app/.SelfTestReceiver" "$@" >/dev/null
}

# 用法：mail send <主题> | mail seen <主题>
mail() {
  python3 - "$@" <<'PY'
import imaplib, smtplib, sys
from email.message import EmailMessage
action, subject = sys.argv[1:]
if action == "send":
    message = EmailMessage()
    message["From"] = "Tester <sender@example.com>"
    message["To"] = "test@example.com"
    message["Subject"] = subject
    message.set_content("hello")
    with smtplib.SMTP("127.0.0.1", 3025) as smtp:
        smtp.send_message(message)
else:
    with imaplib.IMAP4("127.0.0.1", 3143) as imap:
        imap.login("test", "secret")
        imap.select("INBOX", readonly=True)
        found = imap.search(None, "SEEN", "SUBJECT", subject)[1][0]
    sys.exit(not found)
PY
}

notified() {
  local all
  all=$(adb shell dumpsys notification --noredact)
  grep -qF "$1" <<<"$all"
}

on_top() {
  local activities
  activities=$(adb shell dumpsys activity activities)
  grep -E "topResumedActivity|mResumedActivity|ResumedActivity:" <<<"$activities" | grep -qF "$app/.MainActivity"
}
not_on_top() { ! on_top; }

pid() { adb shell pidof "$app" || true; }

task_id() {
  adb shell am stack list | grep -F "$app/" | sed -n 's/.*taskId=\([0-9]*\):.*/\1/p' | head -1
}

# 在通知栏中点击包含指定文字的通知。
tap_notification() {
  adb shell cmd statusbar expand-notifications
  local point
  for _ in $(seq 1 20); do
    sleep 1
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || continue
    point=$(adb shell cat /sdcard/ui.xml | python3 -c '
import re, sys
match = re.search(r"text=\"[^\"]*" + re.escape(sys.argv[1]) + r"[^>]*?bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]\"", sys.stdin.read())
if match:
    a, b, c, d = map(int, match.groups())
    print((a + c) // 2, (b + d) // 2)' "$1")
    if [[ -n $point ]]; then
      shot "notification-$1"
      # shellcheck disable=SC2086
      adb shell input tap $point
      return 0
    fi
  done
  fail "通知栏中没有：$1"
}

online() { adb shell dumpsys connectivity | grep -qE "Active default network: [0-9]+"; }
wait_until "模拟器已联网" 120 online

adb install -r -g "$1"
adb logcat -c

# 1. 从未打开过界面时，后台任务可以独立运行并创建主密钥。
broadcast
expect "worker count=1"
if adb shell dumpsys activity activities | grep -q "$app/.MainActivity"; then
  fail "此时不应存在 Activity"
fi

# 2. 同一进程随后正常打开界面，且能解密后台写入的数据。
before=$(pid)
adb shell am start -W -n "$app/.MainActivity"
expect "ui count=2"
[[ $(pid) == "$before" ]] || fail "进程已重启，未验证共用"

# 3. 进程被杀后，全新的后台进程仍能解密。
adb shell am force-stop "$app"
broadcast
expect "worker count=3"

# 4. 界面存在时，后台任务与它共用核心。
adb shell am start -W -n "$app/.MainActivity"
expect "ui count=4"
broadcast
expect "worker count=5"

# 5. 定时同步在没有界面时发出通知，点击后打开该邮件并标为已读。
adb shell am force-stop "$app"
broadcast --es step account --es server 10.0.2.2:3143:3025:test:secret
expect "account"
mail send periodic-mail
broadcast --es step sync
wait_until "定时同步发出通知" 60 notified periodic-mail
tap_notification periodic-mail
wait_until "点击通知后打开界面" 30 on_top
wait_until "打开通知对应的邮件" 60 mail seen periodic-mail
shot message

# 6. 返回键先回到列表，再回到桌面，进程保持运行。
before=$(pid)
adb shell input keyevent BACK
sleep 2
on_top || fail "第一次返回不应离开应用"
shot list
adb shell input keyevent BACK
wait_until "返回桌面" 15 not_on_top

# 7. 开启实时接收后，划掉界面仍能立即收到新邮件。
adb shell am start -W -n "$app/.MainActivity"
broadcast --es step realtime --ez on true
service_running() { [[ $(adb shell dumpsys activity services "$app/.SyncService") == *isForeground=true* ]]; }
wait_until "实时接收服务已启动" 30 service_running
adb shell am stack remove "$(task_id)"
wait_until "界面已关闭" 15 not_on_top
sleep 5
[[ $(pid) == "$before" ]] || fail "划掉界面后进程不应退出"
mail send realtime-mail
wait_until "实时收到新邮件" 45 notified realtime-mail

# 8. 进程仍在运行时，从通知重新创建界面。
tap_notification realtime-mail
wait_until "重新打开界面" 30 on_top
wait_until "重新创建的界面可以使用" 60 mail seen realtime-mail
[[ $(pid) == "$before" ]] || fail "重新打开界面时进程不应重启"
shot reopened

# 9. 关闭实时接收后服务停止。
broadcast --es step realtime --ez on false
service_stopped() { ! service_running; }
wait_until "实时接收服务已停止" 30 service_stopped
if adb logcat -d -s AndroidRuntime:E | grep -q FATAL; then fail "应用曾经崩溃"; fi

# 10. 应用内更新：用户拒绝后应用照常运行，确认后由系统替换，数据保留。
# 点击文字完全符合的按钮。
tap_button() {
  local point
  for _ in $(seq 1 30); do
    adb shell uiautomator dump /sdcard/ui.xml >/dev/null 2>&1 || { sleep 1; continue; }
    point=$(adb shell cat /sdcard/ui.xml | python3 -c '
import re, sys
match = re.search(r"text=\"" + sys.argv[1] + r"\"[^>]*?bounds=\"\[(\d+),(\d+)\]\[(\d+),(\d+)\]\"", sys.stdin.read(), re.I)
if match:
    a, b, c, d = map(int, match.groups())
    print((a + c) // 2, (b + d) // 2)' "$1")
    if [[ -n $point ]]; then
      shot "button-$1"
      # shellcheck disable=SC2086
      adb shell input tap $point
      return 0
    fi
    sleep 1
  done
  fail "没有出现按钮：$1"
}
installed_at() { adb shell dumpsys package "$app" | sed -n 's/.*lastUpdateTime=//p' | head -1; }
install_log() { adb logcat -d -s MailAggregator:I | grep -qF "$1"; }
replaced() { [[ $(installed_at) != "$first" ]]; }

adb shell appops set "$app" REQUEST_INSTALL_PACKAGES allow
adb push "$1" /data/local/tmp/test.apk >/dev/null
adb shell chmod 644 /data/local/tmp/test.apk
adb shell run-as "$app" cp /data/local/tmp/test.apk test.apk
first=$(installed_at)
adb shell am start -W -n "$app/.MainActivity"
wait_until "界面在前台" 30 on_top

broadcast --es step install
tap_button Cancel
wait_until "识别出用户拒绝安装" 30 install_log "install status 3 INSTALL_FAILED_ABORTED"
[[ $(installed_at) == "$first" ]] || fail "拒绝后不应安装"
wait_until "拒绝后回到应用" 15 on_top

# 系统窗口没有得到回答时再次安装：旧会话被放弃，它的结果不影响新的安装。
broadcast --es step install
confirming() { adb shell dumpsys activity activities | grep -E "ResumedActivity" | grep -q packageinstaller; }
wait_until "系统请求确认" 60 confirming
broadcast --es step install
wait_until "旧的安装已放弃" 60 install_log "Session was abandoned"
# 连同前面两次，共请求确认三次。等新窗口盖住旧窗口后再点。
asked_again() { [[ $(adb logcat -d -s MailAggregator:I | grep -c "install status -1") == 3 ]]; }
wait_until "系统再次请求确认" 60 asked_again
sleep 3
tap_button Update
wait_until "系统已替换应用" 90 replaced
wait_until "提示更新完成" 30 notified "MailAggregator was updated"
tap_notification "MailAggregator was updated"
wait_until "更新后打开界面" 30 on_top
adb shell input keyevent HOME
# 切回桌面后应用稍晚才会得知，在此之前它仍认为界面可见，不弹通知。
stopped() {
  adb shell dumpsys activity activities |
    awk -v name="$app/.MainActivity" '/Hist +#/ { mine = index($0, name) } mine && /state=STOPPED/ { found = 1 } END { exit !found }'
}
wait_until "界面已停止" 30 stopped
mail send after-update
broadcast --es step sync
wait_until "更新后账号仍然可用" 90 notified after-update
if adb logcat -d -s AndroidRuntime:E | grep -q FATAL; then fail "应用曾经崩溃"; fi
