#!/usr/bin/env bash
# 端到端测试应用内更新：构建 0.0.1 和 0.0.2，由本地服务器提供更新，确认旧版
# 拒绝被篡改的安装包，随后更新到新版，并且仍能解密原来的数据。
#
# 用法：scripts/update-test.sh <appimage|deb|nsis|app>
# Linux 需要图形环境和密钥环：xvfb-run -a scripts/with-keyring.sh scripts/update-test.sh appimage
# deb、nsis 和 app 会改动本机已安装的应用、系统授权规则或钥匙串，只能在 CI 中运行。
set -euo pipefail

kind=$1
cd "$(dirname "$0")/.."
if [[ $kind != appimage && -z ${CI:-} ]]; then
  echo "$kind 会改动本机已安装的应用，只能在 CI 中运行" >&2
  exit 1
fi

port=18480
# 编译时写入程序，正式版没有这个设置。
export MA_UPDATE_REPOSITORY=http://127.0.0.1:$port
# macOS 的临时目录是符号链接，Tauri 不允许从这样的路径重启。
work=$(cd "$(mktemp -d)" && pwd -P)
server=
cleanup() {
  [[ -z $server ]] || kill "$server" 2>/dev/null || true
  rm -rf "$work" || true
}
trap cleanup EXIT

native() { if command -v cygpath >/dev/null; then cygpath -m "$1"; else echo "$1"; fi; }

fail() {
  echo "$1" >&2
  echo "结果：$(cat "$work/result" 2>/dev/null || echo 无)" >&2
  tail -n 30 "$work"/data/logs/*.log >&2 2>/dev/null || true
  exit 1
}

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

# ---- 构建 ----

password=test
(cd app && npx tauri signer generate --ci -w "$(native "$work/key")" -p "$password" >/dev/null)
UPDATER_PUBKEY=$(cat "$work/key.pub")
TAURI_SIGNING_PRIVATE_KEY=$(cat "$work/key")
export UPDATER_PUBKEY TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD=$password

(cd app && npm run build)
# 用法：build <版本>，把安装包放到 $work/<版本>/
build() {
  local out=$work/$1 bundle=target/debug/bundle
  rm -rf "$bundle"
  cat >"$work/config.json" <<JSON
{ "version": "$1", "build": { "beforeBuildCommand": "" },
  "plugins": { "updater": { "pubkey": "$UPDATER_PUBKEY" } } }
JSON
  (cd app && npx tauri build --ci --debug --bundles "$kind" --config "$(native "$work/config.json")")
  mkdir -p "$out"
  if [[ $kind == app ]]; then
    local arch=x64
    [[ $(uname -m) != arm64 ]] || arch=aarch64
    COPYFILE_DISABLE=1 tar -czf "$out/MailAggregator_$1_$arch.app.tar.gz" -C "$bundle/macos" MailAggregator.app
  else
    find "$bundle" -maxdepth 2 -type f -name 'MailAggregator_*' -exec cp {} "$out/" \;
  fi
  ls -l "$out"
}
build 0.0.2
build 0.0.1

# ---- 更新服务器 ----

site=$work/site/releases
mkdir -p "$site/latest/download" "$site/download"
mv "$work/0.0.2" "$site/download/v0.0.2"
node scripts/update-manifest.mjs "$(native "$site/download/v0.0.2")" 0.0.2 \
  "$MA_UPDATE_REPOSITORY/releases/download/v0.0.2" --partial
mv "$site/download/v0.0.2/latest.json" "$site/latest/download/"
package=$(ls "$site"/download/v0.0.2/*)
node scripts/static-server.mjs "$(native "$work/site")" "$port" &
server=$!

# ---- 安装旧版 ----

case $kind in
  appimage)
    # 没有 FUSE 时先解压再运行。
    [[ -e /dev/fuse ]] || export APPIMAGE_EXTRACT_AND_RUN=1
    mkdir "$work/apps"
    installed=$work/apps/MailAggregator.AppImage
    cp "$work"/0.0.1/*.AppImage "$installed"
    chmod +x "$installed"
    program=$installed
    ;;
  deb)
    sudo apt-get install -y "$work"/0.0.1/*.deb
    # 代替用户在授权窗口中的确认。
    sudo mkdir -p /etc/polkit-1/rules.d
    echo 'polkit.addRule(function (action) { if (action.id == "org.freedesktop.policykit.exec") return polkit.Result.YES; });' |
      sudo tee /etc/polkit-1/rules.d/00-update-test.rules >/dev/null
    installed=/usr/bin/mailaggregator
    program=$installed
    ;;
  nsis)
    installer=$(cygpath -w "$(ls "$work"/0.0.1/*-setup.exe)")
    INSTALLER=$installer powershell -Command 'Start-Process -Wait -FilePath $env:INSTALLER -ArgumentList "/S"'
    installed=$(cygpath "$LOCALAPPDATA")/MailAggregator/mailaggregator.exe
    program=$installed
    ;;
  app)
    mkdir "$work/apps"
    tar -xzf "$work"/0.0.1/*.app.tar.gz -C "$work/apps"
    installed=$work/apps/MailAggregator.app/Contents/Info.plist
    program=$work/apps/MailAggregator.app/Contents/MacOS/mailaggregator
    ;;
esac

MA_DATA_DIR=$(native "$work/data")
MA_UPDATE_TEST=$(native "$work/result")
export MA_DATA_DIR MA_UPDATE_TEST
result() { [[ $(cat "$work/result" 2>/dev/null) == $1 ]]; }
checksum() { cksum <"$installed"; }
changed() { [[ $(checksum 2>/dev/null) != "$old" ]]; }
old=$(checksum)

# ---- 被篡改的安装包 ----

cp "$package" "$work/original"
printf 'x' >>"$package"
"$program" &
wait_until "拒绝被篡改的安装包" 90 result "failed update_package*"
wait $! || true
! changed || fail "安装包被篡改时不应改动应用"
cp "$work/original" "$package"

# ---- 更新 ----

# 三次启动各计一次：被拒绝的、更新前的和更新后的。
count=3
rm "$work/result"
"$program" &
case $kind in
  appimage | deb)
    # 重新启动的新版沿用环境变量，自己给出结果。
    wait_until "更新后自动重启，数据仍能解密" 90 result "current 0.0.2 count=$count"
    ;;
  nsis)
    running() { MSYS_NO_PATHCONV=1 tasklist /NH /FI "IMAGENAME eq $1" | grep -qi "$1"; }
    finished() { ! running MailAggregator-setup.exe; }
    wait_until "安装程序替换了应用" 120 changed
    wait_until "安装程序已退出" 60 finished
    wait_until "更新后自动重启" 60 running mailaggregator.exe
    MSYS_NO_PATHCONV=1 taskkill /F /IM mailaggregator.exe
    ;;
  app)
    relaunched() { pgrep -f "$program" >/dev/null; }
    wait_until "应用已替换" 90 changed
    wait $! || true
    wait_until "更新后自动重启" 60 relaunched
    pkill -9 -f "$program"
    codesign --verify --deep --strict "$work/apps/MailAggregator.app"
    # 没有苹果证书时，新版会被钥匙串视为另一个程序并询问用户，这里无法回答，只能重新开始。
    security delete-generic-password -s io.github.wzxklm.mailaggregator >/dev/null
    rm -rf "$work/data"
    count=1
    ;;
esac
if [[ $kind == nsis || $kind == app ]]; then
  rm -f "$work/result"
  "$program" &
  wait_until "新版可以运行" 90 result "current 0.0.2 count=$count"
fi
changed || fail "应用没有被替换"
echo "通过：$kind 更新"
