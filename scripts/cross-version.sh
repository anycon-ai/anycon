#!/usr/bin/env bash
# hub 和节点各自发布，升级任一边都要能配合另一边工作（ADR-95、docs/protocol.md § 9）。
# 两个方向都要先跑 bun install 和 just gen-wasm。
# nodes：本地 hub 和 Web UI 配最低支持及最新发布的节点，跑 Playwright 基本流程。
#   先构建 Web UI、编译 debug 版 anycon-hub，并安装 Playwright Chromium。
# hub：本地节点配最新发布的 hub，跑 SDK 的 mock agent 基本流程。
#   先编译 debug 版 anycon-cli，准备好 Docker 和 timeout。镜像里的二进制来自 Debian 12，
#   运行它需要 Linux 和 glibc ≥ 2.36。
# 两个方向都要联网下载已发布的包或镜像，所以不放进 just test。
set -euo pipefail

die() {
  echo "Error: $*" >&2
  exit 1
}

if [[ $# != 1 || ( $1 != nodes && $1 != hub ) ]]; then
  die "Usage: $0 {nodes|hub}"
fi

root=$(cd "$(dirname "$0")/.." && pwd)
cache="$root/target/cross-version"
debug="$root/target/debug"
repo=https://github.com/anycon-ai/anycon
os=$(uname -s)
tmp=
container=

cleanup() {
  if [[ -n $container ]]; then timeout 30 docker rm -fv "$container" >/dev/null || true; fi
  if [[ -n $tmp ]]; then rm -rf "$tmp"; fi
}
trap cleanup EXIT

download() {
  curl -fsSL --retry 3 --connect-timeout 10 --speed-limit 1024 --speed-time 60 --max-time 600 --retry-max-time 600 "$@"
}

# GitHub 的 latest 页面跳到具体标签，下载两个文件时固定用同一个标签。
latest_node() {
  local url tag
  # 命令替换里的 bash 可能关闭 errexit，必须显式检查 curl 的退出状态。
  url=$(curl -fsSL --retry 3 --connect-timeout 10 --max-time 120 --retry-max-time 240 \
    -o /dev/null -w '%{url_effective}' "$repo/releases/latest") ||
    die "Could not reach GitHub to look up the latest anycon release."
  [[ $url == "$repo/releases/tag/"?* ]] || die "GitHub did not redirect to a release tag: $url"
  tag=${url##*/}
  if [[ ! $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    die "Unexpected release tag '$tag'. The repository's latest release is mislabelled, breaking install commands for everyone."
  fi
  echo "${tag#v}"
}

node_target() {
  local arch machine
  machine=$(uname -m) || die "Could not determine the CPU architecture."
  case "$machine" in
    arm64|aarch64) arch=aarch64 ;;
    x86_64|amd64) arch=x86_64 ;;
    *) die "Unsupported CPU architecture: $machine" ;;
  esac
  case "$os" in
    Darwin) echo "$arch-apple-darwin" ;;
    Linux) echo "$arch-unknown-linux-gnu" ;;
    *) die "Unsupported platform: $os" ;;
  esac
}

# 在临时目录里完成校验，最后才把整份解压目录移到缓存路径。
check_node() {
  local actual
  actual=$("$1" --version)
  [[ $actual == "anycon $2" ]] || die "Expected anycon $2, got '$actual'."
}

test_node() {
  local version=$1 name="anycon-$target" base="$repo/releases/download/v$1"
  local archive="$name.tar.gz"
  local cli="$cache/$version-$target/anycon"
  if [[ -x $cli ]]; then
    check_node "$cli" "$version"
  else
    tmp=$(mktemp -d "$cache/download.XXXXXXXX")
    (
      cd "$tmp"
      download -o "$archive" "$base/$archive"
      download -o "$archive.sha256" "$base/$archive.sha256"
      "${checksum[@]}" -c "$archive.sha256" || die "SHA-256 verification failed for $archive."
      tar -xzf "$archive" "$name/anycon"
      check_node "$tmp/$name/anycon" "$version"
    )
    mv "$tmp/$name" "$cache/$version-$target"
    rm -rf "$tmp"
    tmp=
  fi
  echo "Testing $hub_version (local) with anycon $1 (released)"
  (cd "$root/e2e" && E2E_CLI_BIN="$cli" bunx playwright test tests/happy-path.spec.ts)
}

nodes() {
  local hub=${E2E_HUB_BIN:-$debug/anycon-hub}
  [[ -f $root/web/dist/index.html ]] ||
    die "Missing web/dist/index.html. Run just gen-wasm && bun run --cwd web build, then touch crates/hub/build.rs && cargo build -p anycon-hub to embed the web app."
  [[ -x $hub ]] || die "Missing $hub. Run cargo build -p anycon-hub first."
  local -a checksum
  if command -v sha256sum >/dev/null 2>&1; then
    checksum=(sha256sum)
  elif command -v shasum >/dev/null 2>&1; then
    checksum=(shasum -a 256)
  else
    die "This script needs sha256sum or shasum."
  fi
  local minimum latest target hub_version
  minimum=$(awk -F '"' '
    /^\[/ { section = $1 }
    section == "[package.metadata.anycon]" && /^min-node-version *= *"[^"]+" *(#.*)?$/ { print $2 }
  ' "$root/crates/hub/Cargo.toml")
  [[ $minimum =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] ||
    die "Missing or invalid min-node-version in crates/hub/Cargo.toml (expected X.Y.Z)."
  hub_version=$("$hub" --version)
  target=$(node_target)
  latest=$(latest_node)
  mkdir -p "$cache"
  test_node "$minimum"
  if [[ $latest != "$minimum" ]]; then test_node "$latest"; fi
}

hub() {
  [[ $os == Linux ]] || die "The hub test requires Linux because the image contains a Linux binary."
  [[ -x $debug/anycon ]] || die "Missing target/debug/anycon. Run cargo build -p anycon-cli first."
  local image=ghcr.io/anycon-ai/hub:latest hub_version node_version
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/hub.XXXXXXXX")
  ln -s "$debug/anycon" "$tmp/anycon"
  timeout 240 docker pull "$image" || die "docker pull failed or timed out for $image."
  container=$(timeout 30 docker create "$image") || die "docker create failed or timed out for $image."
  timeout 60 docker cp "$container:/usr/local/bin/anycon-hub" "$tmp/anycon-hub" ||
    die "docker cp failed or timed out while copying anycon-hub from $container."
  timeout 30 docker rm -v "$container" >/dev/null
  container=
  hub_version=$("$tmp/anycon-hub" --version)
  node_version=$("$tmp/anycon" --version)
  echo "Testing $hub_version (released) with $node_version (local)"
  cd "$root/packages/sdk"
  ANYCON_BIN_DIR="$tmp" ANYCON_SDK_REAL=1 bun test --timeout 60000 -t 'mock agent' tests/real.e2e.test.ts
}

"$@"
