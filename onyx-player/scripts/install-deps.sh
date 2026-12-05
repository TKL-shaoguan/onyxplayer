#!/usr/bin/env bash
# Install the build-time dependencies of Onyx on the common Linux distributions.
#
# Usage:
#   ./scripts/install-deps.sh          # show the commands for this distro
#   sudo ./scripts/install-deps.sh --apply   # run them
#
# The project links against the *system* FFmpeg (7.0 or newer). Building FFmpeg
# from source works too but is out of scope here.
set -u

APPLY=0
[ "${1:-}" = "--apply" ] && APPLY=1

if [ -r /etc/os-release ]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    DISTRO_ID="${ID:-unknown}"
    DISTRO_LIKE="${ID_LIKE:-}"
else
    DISTRO_ID=unknown
    DISTRO_LIKE=
fi

# Packages needed on every distro:
#   libav*-dev          demux/decode/scale/resample
#   libasound2-dev      ALSA (cpal)
#   libx11/xkbcommon    windowing + input (winit)
#   libgl1-mesa-dev     OpenGL (glow renderer)
#   libclang-dev        bindgen, used by ffmpeg-sys-next at build time
#   pkg-config, gcc, make, git
case "$DISTRO_ID $DISTRO_LIKE" in
    *debian*|*ubuntu*|*linuxmint*|*pop*)
        PKGS="build-essential pkg-config libclang-dev libavformat-dev libavcodec-dev \
libavutil-dev libswscale-dev libswresample-dev libavfilter-dev libavdevice-dev \
libasound2-dev libx11-dev libxkbcommon-dev libwayland-dev libgl1-mesa-dev \
libegl1-mesa-dev libudev-dev"
        CMD="sudo apt-get update && sudo apt-get install -y $PKGS"
        ;;
    *arch*|*manjaro*|*endeavour*)
        PKGS="base-devel clang ffmpeg alsa-lib libx11 libxkbcommon wayland mesa"
        CMD="sudo pacman -S --needed --noconfirm $PKGS"
        ;;
    *fedora*|*rhel*|*centos*)
        PKGS="gcc gcc-c++ make pkgconf-pkg-config clang-devel ffmpeg-devel \
alsa-lib-devel libX11-devel libxkbcommon-devel wayland-devel mesa-libGL-devel \
mesa-libEGL-devel systemd-devel"
        CMD="sudo dnf install -y $PKGS"
        ;;
    *opensuse*|*suse*)
        PKGS="gcc gcc-c++ make pkg-config clang-devel ffmpeg-devel alsa-devel \
libX11-devel libxkbcommon-devel wayland-devel Mesa-libGL-devel systemd-devel"
        CMD="sudo zypper install -y $PKGS"
        ;;
    *void*)
        PKGS="base-devel pkg-config clang ffmpeg-devel alsa-lib-devel libX11-devel \
libxkbcommon-devel wayland-devel MesaLib-devel"
        CMD="sudo xbps-install -Sy $PKGS"
        ;;
    *)
        echo "未识别的发行版（ID=$DISTRO_ID）。请手动安装：FFmpeg 开发包、ALSA 开发包、"
        echo "X11/wayland 开发包、OpenGL 开发包、libclang、pkg-config、gcc。"
        exit 1
        ;;
esac

echo "发行版: ${PRETTY_NAME:-$DISTRO_ID}"
echo
echo "需要安装的包:"
echo "  $PKGS"
echo
echo "对应命令:"
echo "  $CMD"
echo

if [ "$APPLY" -ne 1 ]; then
    echo "（加 --apply 直接执行）"
    exit 0
fi

if [ "$(id -u)" -ne 0 ] && ! command -v sudo >/dev/null 2>&1; then
    echo "需要 root 权限，或安装 sudo 后重试。" >&2
    exit 1
fi
eval "$CMD"
