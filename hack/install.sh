#!/bin/sh
set -eu

die() {
    echo "spore: $*" >&2
    exit 1
}

download() {
    curl -qfsSL --proto '=https' --retry 2 -o "$2" "$1"
}

[ "$#" -le 1 ] || die 'Usage: install.sh [VERSION|latest]'
tag=${1:-}
case "$tag" in
    ''|latest) tag= ;;
    *[!a-zA-Z0-9._-]*) die "Invalid version: $tag" ;;
    [0-9]*) tag=v$tag ;;
    v[0-9]*) ;;
    *) die 'Usage: install.sh [VERSION|latest]' ;;
esac

os=$(uname -s)
arch=$(uname -m)
case "$os" in
    Linux) target=unknown-linux-gnu ;;
    Darwin) target=apple-darwin ;;
    *) die "Unsupported OS: $os" ;;
esac
case "$arch" in
    x86_64|amd64) arch=x86_64 ;;
    aarch64|arm64) arch=aarch64 ;;
    *) die "Unsupported architecture: $arch" ;;
esac

repo=mycelio-ru/spore
archive=spore-$arch-$target.tar.gz
dir=${SPORE_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}
tmp=$(mktemp -d "${TMPDIR:-/tmp}/spore.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

if [ -z "$tag" ]; then
    command -v jq >/dev/null || die 'Install jq for automatic selection or specify a version'
    page=1
    while :; do
        file=$tmp/releases-$page.json
        download "https://api.github.com/repos/$repo/releases?per_page=100&page=$page" "$file"
        count=$(jq -e 'if type == "array" then length else error("Invalid release list") end' "$file")
        [ "$count" -eq 100 ] || break
        page=$((page + 1))
    done
    tag=$(jq -sr --arg archive "$archive" '
        add | map(select(
            (.draft or .prerelease | not) and
            (.tag_name | test("^v[0-9]+[.][0-9]+[.][0-9]+$")) and
            any(.assets[]; .name == $archive) and
            any(.assets[]; .name == ($archive + ".sha256"))
        ) | .tag_name)
        | max_by(.[1:] | split(".") | map(tonumber)) // empty
    ' "$tmp"/releases-*.json)
    [ -n "$tag" ] || die "No stable release with an archive and checksum for $arch-$target"
fi

echo "Downloading $archive ($tag)"
url=https://github.com/$repo/releases/download/$tag/$archive
download "$url" "$tmp/$archive"
download "$url.sha256" "$tmp/$archive.sha256"
if command -v sha256sum >/dev/null; then
    actual=$(sha256sum "$tmp/$archive")
else
    actual=$(shasum -a 256 "$tmp/$archive")
fi
read -r expected _ < "$tmp/$archive.sha256"
[ "${actual%% *}" = "$expected" ] || die "SHA-256 mismatch: $archive"

tar -xzf "$tmp/$archive" -C "$tmp" spore
[ -f "$tmp/spore" ] && [ ! -L "$tmp/spore" ] && [ -s "$tmp/spore" ] || die 'Invalid spore binary'
[ ! -d "$dir/spore" ] || die "$dir/spore is a directory"
mkdir -p "$dir"
install -m 755 "$tmp/spore" "$dir/spore"
echo "Installed Spore $tag to $dir/spore"
case ":$PATH:" in
    *":$dir:"*) ;;
    *)
        echo 'To run spore, add this line to your shell profile:'
        printf 'export PATH="%s:$PATH"\n' "$(printf '%s' "$dir" | sed 's/["\\$`]/\\&/g')"
        ;;
esac
