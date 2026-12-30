#!/bin/sh
# Lays the pinned sherpa-onnx static libraries' archive into the folder named, where the crate's build takes it from
# (.cargo/config.toml): the crate itself checks no content.
set -eu

destination="${1:?the folder to lay the archive into}"
version=2.0.4
sha256=26b2dcc7d07885bf3d0662c656bd6f8bdd24f83dad024fead68b1571aba052ed
name="sherpa-onnx-v$version-linux-x64-static-lib.tar.bz2"
cache="$HOME/.cache/bmo-voice"
archive="$cache/$name"

pinned() {
  echo "$sha256  $1" | sha256sum --check --status
}

mkdir -p "$cache" "$destination"
# The download happens in a folder of this run's own, so runs side by side never meet.
work="$(mktemp -d "$cache/work.XXXXXX")"
trap 'rm -rf "${work:?}"' EXIT

if ! { [ -f "$archive" ] && pinned "$archive"; }; then
  curl -fsSL -o "$work/$name" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$version/$name"
  pinned "$work/$name" || { echo "the downloaded $name is not the pinned one" >&2; exit 1; }
  mv "$work/$name" "$archive"
fi

if ! { [ -f "$destination/$name" ] && pinned "$destination/$name"; }; then
  cp "$archive" "$work/$name"
  mv "$work/$name" "$destination/$name"
fi
