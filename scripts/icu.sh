#!/bin/sh
# Lays ICU4C's shared libraries and licence into the folder named, which is replaced whole. They are the maker's own
# build on Ubuntu 22.04, the floor a release is packed for.
set -eu

destination="${1:?the folder to lay ICU into}"
version=78.3
major=78
sha256=9c8abe58a20cf82ea22341d8125272094f7fca2414173cbc2d8742feb84566a2
name="icu4c-$version-Ubuntu22.04-x64"
cache="$HOME/.cache/bmo-voice"
archive="$cache/$name.tgz"

pinned() {
  echo "$sha256  $1" | sha256sum --check --status
}

mkdir -p "$cache"
# The download and the unpacking both happen in a folder of this run's own, so runs side by side never meet.
work="$(mktemp -d "$cache/work.XXXXXX")"
trap 'rm -rf "${work:?}"' EXIT

if ! { [ -f "$archive" ] && pinned "$archive"; }; then
  curl -fsSL -o "$work/$name.tgz" "https://github.com/unicode-org/icu/releases/download/release-$version/$name.tgz"
  pinned "$work/$name.tgz" || { echo "the downloaded $name.tgz is not the pinned one" >&2; exit 1; }
  mv "$work/$name.tgz" "$archive"
fi

tar -xzf "$archive" -C "$work"
rm -rf "${destination:?}"
mkdir -p "$destination"
for library in icudata icuuc icui18n; do
  cp -L "$work/icu/usr/local/lib/lib$library.so.$major" "$destination/"
done
cp "$work/icu/usr/local/share/icu/$version/LICENSE" "$destination/"
