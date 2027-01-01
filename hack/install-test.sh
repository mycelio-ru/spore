#!/bin/sh
set -eu
cd "$(dirname "$0")"

tmp=$(mktemp -d "${TMPDIR:-/tmp}/spore-test.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
unset SPORE_INSTALL_DIR
export PATH="$tmp:$PATH" HOME="$tmp/home" TMPDIR="$tmp/work"
mkdir "$TMPDIR"
printf 'test binary\n' > "$tmp/spore"
tar -czf "$tmp/archive" -C "$tmp" spore
shasum -a 256 "$tmp/archive" > "$tmp/archive.sha256"

cat > "$tmp/uname" <<'EOF'
#!/bin/sh
case "$1" in
    -s) echo Darwin ;;
    -m) echo arm64 ;;
esac
EOF
cat > "$tmp/curl" <<'EOF'
#!/bin/sh
set -eu
while [ "$1" != -o ]; do shift; done
base=$(dirname "$0")
case "$3" in
    https://api.github.com/*) cp "$base/releases" "$2" ;;
    */download/"$want"/spore-aarch64-apple-darwin.tar.gz) cp "$base/archive" "$2" ;;
    */download/"$want"/spore-aarch64-apple-darwin.tar.gz.sha256) cp "$base/archive.sha256" "$2" ;;
    *) echo "Unexpected URL: $3" >&2; exit 1 ;;
esac
EOF
chmod +x "$tmp/uname" "$tmp/curl"

jq -n --arg name spore-aarch64-apple-darwin.tar.gz '
    [{tag_name:"latest"}, {tag_name:"v1.9.0"}, {tag_name:"v1.10.0"},
     {tag_name:"v2.0.0-rc.1"}, {tag_name:"v3.0.0", prerelease:true},
     {tag_name:"v4.0.0", draft:true}]
    | map(.assets = [{name:$name}, {name:($name + ".sha256")}])
    + [{tag_name:"v5.0.0", assets:[]}]
' > "$tmp/releases"
want=v1.10.0 ./install.sh > "$tmp/log"
test -x "$HOME/.local/bin/spore"
cmp "$tmp/spore" "$HOME/.local/bin/spore"
grep -Fxq "export PATH=\"$HOME/.local/bin:\$PATH\"" "$tmp/log"
export SPORE_INSTALL_DIR="$tmp/local bin"
export PATH="$SPORE_INSTALL_DIR:$PATH"
want=v1.10.0 ./install.sh latest > "$tmp/log"
if grep -q 'export PATH=' "$tmp/log"; then exit 1; fi
test -x "$SPORE_INSTALL_DIR/spore"
echo '[]' > "$tmp/releases"
if ./install.sh 2>"$tmp/error"; then exit 1; fi
grep -q 'No stable release' "$tmp/error"
cmp "$tmp/spore" "$SPORE_INSTALL_DIR/spore"
want=v1.9.0 ./install.sh 1.9.0
echo corrupt > "$tmp/archive"
if want=v1.9.0 ./install.sh v1.9.0 2>"$tmp/error"; then exit 1; fi
grep -q 'SHA-256 mismatch' "$tmp/error"
cmp "$tmp/spore" "$SPORE_INSTALL_DIR/spore"
test -z "$(ls -A "$TMPDIR")"
