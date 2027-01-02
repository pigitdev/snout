#!/bin/sh
# Installs the latest Snout from its GitHub releases, or puts it in place of
# an older one:
#
#   curl -fsSL https://raw.githubusercontent.com/pigitdev/snout/main/install.sh | sh
#
# With --latest it prints the latest version and installs nothing. PiGit runs
# this script too, on this computer and on a machine.
#
#   SNOUT_BIN_DIR  where `snout` goes: ~/.local/bin when it is not set
#
# The archive is checked against the release's SHA256SUMS, and the program is
# replaced in one step, so a session that runs keeps the one it started with.
set -eu

releases=https://github.com/pigitdev/snout/releases

fail() {
  echo "$1" >&2
  exit 1
}

fetch() {
  if command -v curl >/dev/null 2>&1; then
    curl --proto '=https' --proto-redir '=https' -fsSL --retry 2 --connect-timeout 20 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -T 20 -O "$2" "$1"
  else
    fail "Installing Snout needs curl or wget."
  fi
}

digest() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1"
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1"
  else
    fail "Checking Snout's archive needs sha256sum or shasum."
  fi | cut -d ' ' -f 1
}

system=$(uname -s)
architecture=$(uname -m)
# a shell under Rosetta says x86_64 on Apple silicon
if [ "$system" = Darwin ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  architecture=arm64
fi
case "$system-$architecture" in
  Linux-x86_64 | Linux-amd64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) fail "Snout has no release for $system on $architecture." ;;
esac

work=$(mktemp -d)
new=""
trap 'rm -rf "$work" ${new:+"$new"}' EXIT
trap 'exit 1' HUP INT TERM

fetch "$releases/latest/download/SHA256SUMS" "$work/sums" ||
  fail "Snout's releases could not be reached."
line=$(grep -E "^[0-9a-f]{64}  snout-v[0-9A-Za-z.+-]+-$target\.tar\.gz\$" "$work/sums" | head -n 1)
[ -n "$line" ] || fail "The latest release of Snout has no build for $target."
expected=${line%% *}
archive=${line##* }
folder=${archive%.tar.gz}
version=${folder#snout-v}
version=${version%-"$target"}

if [ "${1:-}" = --latest ]; then
  echo "$version"
  exit 0
fi

bin=${SNOUT_BIN_DIR:-$HOME/.local/bin}
if [ -L "$bin/snout" ]; then
  fail "$bin/snout is a link that something else made. Update Snout there."
fi
if [ -x "$bin/snout" ] && [ "$("$bin/snout" --version 2>/dev/null)" = "snout $version" ]; then
  echo "Snout $version is installed in $bin."
  exit 0
fi

echo "Downloading Snout $version"
fetch "$releases/download/v$version/$archive" "$work/$archive" ||
  fail "Snout $version could not be downloaded."
[ "$(digest "$work/$archive")" = "$expected" ] ||
  fail "The archive of Snout $version is not the one its release names. Nothing was installed."
tar -xzf "$work/$archive" -C "$work" "$folder/snout"
"$work/$folder/snout" --version >/dev/null ||
  fail "Snout $version does not run on this computer. Nothing was installed."

mkdir -p "$bin"
new="$bin/.snout.$$"
cp "$work/$folder/snout" "$new"
chmod 755 "$new"
mv -f "$new" "$bin/snout"
new=""
echo "Installed Snout $version in $bin."
case ":$PATH:" in
  *":$bin:"*) ;;
  *) echo "Add $bin to your PATH to run snout by its name." ;;
esac
