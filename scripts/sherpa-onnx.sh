#!/bin/sh
# Lays the pinned sherpa-onnx shared libraries into the folder named, which is replaced whole. The C interface finds
# the ONNX runtime it was built with in its own folder, so the two stay together.
set -eu

destination="${1:?the folder to lay the libraries into}"
version=2.0.4
sha256=aa6c181dc00285bb56ad0c9d7dcce77e536d44e265f96cb87da29cc8761ab242
name="sherpa-onnx-v$version-linux-x64-shared-lib"
cache="$HOME/.cache/bmo-voice"
archive="$cache/$name.tar.bz2"

pinned() {
  echo "$sha256  $1" | sha256sum --check --status
}

mkdir -p "$cache"
# The download and the unpacking both happen in a folder of this run's own, so runs side by side never meet.
work="$(mktemp -d "$cache/work.XXXXXX")"
trap 'rm -rf "${work:?}"' EXIT

if ! { [ -f "$archive" ] && pinned "$archive"; }; then
  curl -fsSL -o "$work/$name.tar.bz2" "https://github.com/k2-fsa/sherpa-onnx/releases/download/v$version/$name.tar.bz2"
  pinned "$work/$name.tar.bz2" || { echo "the downloaded $name.tar.bz2 is not the pinned one" >&2; exit 1; }
  mv "$work/$name.tar.bz2" "$archive"
fi

tar -xjf "$archive" -C "$work"
rm -rf "${destination:?}"
mkdir -p "$destination"
cp "$work/$name/lib/libsherpa-onnx-c-api.so" "$work/$name/lib/libonnxruntime.so" "$destination/"
