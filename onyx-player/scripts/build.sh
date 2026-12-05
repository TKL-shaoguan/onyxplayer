#!/usr/bin/env bash
# Build Onyx.
#
#   ./scripts/build.sh              # release build (default)
#   ./scripts/build.sh debug        # fast, unoptimised
#   ./scripts/build.sh release --offline
#
# Output: target/<profile>/onyx
set -euo pipefail

cd "$(dirname "$0")/.."

PROFILE="${1:-release}"
shift || true

case "$PROFILE" in
    release) FLAGS=(--release) ;;
    debug)   FLAGS=() ;;
    *)       echo "用法: $0 [release|debug] [额外的 cargo 参数]" >&2; exit 2 ;;
esac

if ! command -v cargo >/dev/null 2>&1; then
    echo "未找到 cargo。请先安装 Rust 工具链：" >&2
    echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
    exit 1
fi

if ! pkg-config --exists libavcodec 2>/dev/null; then
    echo "未找到 FFmpeg 开发文件。请先运行 ./scripts/install-deps.sh" >&2
    exit 1
fi

echo "==> FFmpeg $(pkg-config --modversion libavcodec) / $(pkg-config --modversion libavformat)"
echo "==> cargo $(cargo --version)"
echo "==> 构建（$PROFILE）"

cargo build "${FLAGS[@]}" "$@"

BIN="target/${PROFILE}/onyx"
echo
echo "==> 完成: $BIN ($(du -h "$BIN" | cut -f1))"
echo "    运行: $BIN [文件]"
