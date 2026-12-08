#!/bin/sh
# Ubuntu 24.04 only packages libdisplay-info 0.1.1, but niri needs >= 0.2 (the `v0_2`
# feature of the libdisplay-info crate, used for HDR metadata). Build it from source.
set -eu

VERSION="${LIBDISPLAY_INFO_VERSION:-0.2.0}"

sudo apt-get install -y meson ninja-build hwdata

src="$(mktemp -d)"
git clone --depth 1 --branch "$VERSION" \
  https://gitlab.freedesktop.org/emersion/libdisplay-info.git "$src"
meson setup "$src/build" "$src" --prefix=/usr/local --buildtype=release
ninja -C "$src/build"
sudo ninja -C "$src/build" install
sudo ldconfig
pkg-config --modversion libdisplay-info
