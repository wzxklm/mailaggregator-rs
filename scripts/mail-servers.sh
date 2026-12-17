#!/usr/bin/env bash
# 启动测试用邮件服务器，运行给定命令，结束后清理。
# 用法：scripts/mail-servers.sh cargo test --workspace -- --include-ignored
# 只监听 127.0.0.1。没有安装 Dovecot 的系统（Windows、macOS）只启动 GreenMail。
set -euo pipefail

version=2.1.18
sha256=${GREENMAIL_SHA256:-8f019f365616fd530a0ca68460a29bd65df646301f89ac4b762981813f0d1387}
cache=${MA_TEST_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/mailaggregator-test}
jar=$cache/greenmail-$version.jar
work=$(mktemp -d)
pids=()

cleanup() {
  for pid in ${pids[@]+"${pids[@]}"}; do kill "$pid" 2>/dev/null || true; done
  wait 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

digest() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1
}

wait_for() {
  for _ in $(seq 1 100); do
    if (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; then return 0; fi
    sleep 0.2
  done
  echo "端口 $1 未能启动：" >&2
  cat "$work"/*.log >&2 || true
  return 1
}

if [[ ! -f $jar ]] || [[ $(digest "$jar") != "$sha256" ]]; then
  mkdir -p "$cache"
  curl -fsSL --retry 3 -o "$jar" \
    "https://repo1.maven.org/maven2/com/icegreen/greenmail-standalone/$version/greenmail-standalone-$version.jar"
  if [[ $(digest "$jar") != "$sha256" ]]; then
    echo "GreenMail 校验和不符" >&2
    rm -f "$jar"
    exit 1
  fi
fi

java -Dgreenmail.setup.test.smtp -Dgreenmail.setup.test.imap \
  -Dgreenmail.hostname=127.0.0.1 -Dgreenmail.users=test:secret@example.com \
  -jar "$jar" >"$work/greenmail.log" 2>&1 &
pids+=($!)

if command -v dovecot >/dev/null; then
  user=$(id -un)
  mkdir -p "$work/dovecot"
  cat >"$work/dovecot.conf" <<CONF
base_dir = $work/dovecot/run
state_dir = $work/dovecot/state
log_path = $work/dovecot.log
protocols = imap
listen = 127.0.0.1
ssl = no
disable_plaintext_auth = no
default_internal_user = $user
default_login_user = $user
default_internal_group = $(id -gn)
mail_location = maildir:$work/dovecot/mail/%u
first_valid_uid = 1
namespace inbox {
  inbox = yes
  separator = /
  mailbox Sent {
    auto = create
    special_use = \Sent
  }
  mailbox Trash {
    auto = create
    special_use = \Trash
  }
}
passdb {
  driver = static
  args = password=secret
}
userdb {
  driver = static
  args = uid=$(id -u) gid=$(id -g) home=$work/dovecot/home/%u
}
service anvil {
  chroot =
}
service imap-login {
  chroot =
  inet_listener imap {
    port = 3144
  }
  inet_listener imaps {
    port = 0
  }
}
CONF
  "$(command -v dovecot)" -F -c "$work/dovecot.conf" >"$work/dovecot-out.log" 2>&1 &
  pids+=($!)
  wait_for 3144
  export MA_TEST_DOVECOT=127.0.0.1:3144:test:secret
fi

wait_for 3143
wait_for 3025
export MA_TEST_GREENMAIL=127.0.0.1:3143:test:secret
export MA_TEST_GREENMAIL_SMTP=127.0.0.1:3025:test:secret
"$@"
