#!/bin/sh
# Builds the extension for this machine, lays it out as rhun installs it (with the pinned
# Tailwind CSS language server in bin/, as the release packs it), and runs tests/basic.txt
# headlessly against a rhun binary on tests/proj. usage: tests/run.sh [RHUN]; UPDATE=1 writes tests/basic.expected.
# The server's npm tarball is kept in target/tailwindcss-cache between runs; node must be on PATH.
set -e
cd "$(dirname "$0")/.."
RHUN=${1:-$(command -v rhun || echo "$HOME/.local/bin/rhun")}
name=$(sed -n 's/^name *= *//p' extension.ini | head -1)
owner=$(sed -n 's/^owner *= *//p' extension.ini | head -1)
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) target=linux-x86_64 ;;
    Darwin-arm64) target=macos-arm64 ;;
    *) echo "no target for $(uname -s)-$(uname -m)"; exit 77 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
dir=$work/exts/$owner/$name
mkdir -p "$dir/bin" "$work/config/rhun" "$work/state" "$work/tmp"
sh tests/layout.sh "$dir"  # what the release ships: the manifest, the icon, the README, ...
cargo build --release --quiet
cp "target/release/$name" "$dir/bin/$name-$target"
TAILWINDCSS_CACHE=$PWD/target/tailwindcss-cache sh tools/fetch-tailwindcss.sh "$dir/bin"
cp -R tests/proj "$work/proj"
printf '[files]\nrestore_session = false\nrestore_project = false\n[updates]\ncheck = false\n[git]\nenabled = false\n[ui]\nsidebar = false\nagents_panel = false\n[editor]\ncursor_blink = false\n' > "$work/config/rhun/config"
sed -e "s|proj/|$work/proj/|" tests/basic.txt > "$work/basic.txt"
# confined=2 is a Linux without unprivileged user namespaces (GitHub's Ubuntu runners): Landlock
# holds the files all the same
HOME=$work XDG_CONFIG_HOME=$work/config XDG_STATE_HOME=$work/state TMPDIR=$work/tmp \
    "$RHUN" "$work/proj" --headless 1000x600 --scale 1 --extensions "$work/exts" --script "$work/basic.txt" 2>&1 |
    sed -e 's/pid=[1-9][0-9]*/pid=PID/' -e 's/ at=[0-9,]*/ at=X,Y,W,H/' -e 's/ confined=2/ confined=1/' -e 's/ y=[0-9]*/ y=Y/' -e "s|$work/|WORK/|g" > "$work/out.txt"
[ -z "$UPDATE" ] || cp "$work/out.txt" tests/basic.expected  # UPDATE=1 writes the expected output
if cmp -s "$work/out.txt" tests/basic.expected; then
    echo "ok   basic"
else
    echo "FAIL basic"; diff tests/basic.expected "$work/out.txt" || true
    echo "--- the extension's log"; cat "$work/state/rhun/extensions/$owner--$name.log" 2>/dev/null || true
    exit 1
fi
