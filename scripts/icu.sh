#!/bin/sh
# Lays ICU4C's shared libraries and licence, built from the pinned source, into the folder named, which is replaced
# whole. The build is kept by the hash of the source and of this script, so a machine builds it once.
set -eu

destination="${1:?the folder to lay ICU into}"
version=79.1
major=79
sha256=06fa63ecb521048f8082f12ad988f6b678d90cbd88aafce24cbc94902b191d99
name="icu4c-$version-sources"
cache="$HOME/.cache/bmo-voice"
archive="$cache/$name.tgz"
kept="$cache/icu-$(printf '%s' "$sha256" | cat - "$0" | sha256sum | cut -c1-16)"

pinned() {
  echo "$sha256  $1" | sha256sum --check --status
}

lay() {
  rm -rf "${destination:?}"
  mkdir -p "$destination"
  cp "$kept"/* "$destination/"
}

if [ -d "$kept" ]; then
  lay
  exit 0
fi

mkdir -p "$cache"
# The download and the build happen in a folder of this run's own, so runs side by side never meet.
work="$(mktemp -d "$cache/work.XXXXXX")"
trap 'rm -rf "${work:?}"' EXIT

if ! { [ -f "$archive" ] && pinned "$archive"; }; then
  curl -fsSL -o "$work/$name.tgz" "https://github.com/unicode-org/icu/releases/download/release-$version/$name.tgz"
  pinned "$work/$name.tgz" || { echo "the downloaded $name.tgz is not the pinned one" >&2; exit 1; }
  mv "$work/$name.tgz" "$archive"
fi

tar -xzf "$archive" -C "$work"
(
  cd "$work/icu/source"
  ./configure --prefix="$work/installed" --libdir="$work/installed/lib" \
    --disable-tests --disable-samples --disable-extras --disable-icuio
  make -j"$(nproc)"
  make install
) > "$work/build.log" 2>&1 || { tail -n 40 "$work/build.log" >&2; exit 1; }

mkdir "$work/kept"
for library in icudata icuuc icui18n; do
  cp -L "$work/installed/lib/lib$library.so.$major" "$work/kept/"
done
cp "$work/icu/LICENSE" "$work/kept/"
# Another run may have kept the same build first; its folder is then used.
mv -T "$work/kept" "$kept" 2>/dev/null || [ -d "$kept" ]
lay
