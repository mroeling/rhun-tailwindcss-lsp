#!/bin/sh
# Puts the pinned @tailwindcss/language-server npm package into DIR/tailwindcss-language-server/
# (its package.json, LICENSE, ThirdPartyNotices.txt and bin/: the bundled server, its helper and
# the @parcel/watcher addons for every system), after checking the tarball against the digest
# pinned here. The package has no dependencies and is the same for every rhun target; Node.js runs
# it (the extension starts `node`, found on PATH). The release workflow packs it beside the
# extension's program; tests/run.sh and tests/check.sh lay it out the same way. A new release: its
# version and the tarball's SHA-256 (npm view @tailwindcss/language-server@VERSION dist.tarball,
# then sha256sum of the download from registry.npmjs.org).
# usage: tools/fetch-tailwindcss.sh DIR; TAILWINDCSS_CACHE=DIR keeps the tarball between runs.
set -e
dest=$1
[ -n "$dest" ] || { echo "usage: tools/fetch-tailwindcss.sh DIR" >&2; exit 2; }

version=0.16.0
sum=89de5ef780d14e54a11cdb0832682cf937d37a1a1c35e17eb2a552272d7aa1ad
asset=language-server-$version.tgz

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
    else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive=$work/$asset
if [ -n "$TAILWINDCSS_CACHE" ] && [ -f "$TAILWINDCSS_CACHE/$asset" ]; then
    cp "$TAILWINDCSS_CACHE/$asset" "$archive"
else
    curl -fsSL --retry 3 -o "$archive" \
        "https://registry.npmjs.org/@tailwindcss/language-server/-/$asset"
fi
got=$(sha256 "$archive")
if [ "$got" != "$sum" ]; then
    echo "$asset: digest $got, not the pinned $sum" >&2
    exit 1
fi
if [ -n "$TAILWINDCSS_CACHE" ]; then
    mkdir -p "$TAILWINDCSS_CACHE"
    cp "$archive" "$TAILWINDCSS_CACHE/$asset"
fi

mkdir -p "$work/x"
tar -xzf "$archive" -C "$work/x"
# the CSS language server the package also brings is not used
rm -f "$work/x/package/bin/css-language-server" "$work/x/package/README.md"
rm -rf "$dest/tailwindcss-language-server"
mkdir -p "$dest"
mv "$work/x/package" "$dest/tailwindcss-language-server"
