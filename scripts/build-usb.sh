#!/usr/bin/env bash
# Builds the programs for the USB stick and puts them in dist/pos-admin-usb/, ready to copy to the stick.
#
#   scripts/build-usb.sh            Windows programs (the tills run Windows)
#   scripts/build-usb.sh linux      Linux programs
#   scripts/build-usb.sh both
#
# What you get, per system:
#   pos-admin(.exe)       the command-line program
#   pos-admin-gui(.exe)   the window
# plus README-USB.txt, a "command line" shortcut for Windows, and SHA256SUMS.txt.
#
# Building the Windows programs on Linux needs the MinGW compiler and the Windows Rust target
# (Arch:  sudo pacman -S mingw-w64-gcc ; rustup target add x86_64-pc-windows-gnu). Building the window needs
# Rust 1.95 or newer. The Windows programs are self-contained (the C runtime is linked in), so they run from the
# stick on a PC with nothing installed; they need Windows 10 or newer.
set -euo pipefail
cd "$(dirname "$0")/.."

want="${1:-windows}"
case "$want" in windows | linux | both) ;; *) echo "usage: $0 [windows|linux|both]" >&2; exit 2 ;; esac

out="dist/pos-admin-usb"
tdir="${CARGO_TARGET_DIR:-target}"
rm -rf "$out"
mkdir -p "$out"

crlf() { sed 's/$/\r/' "$1" > "$2"; }   # Notepad-friendly line endings

if [[ "$want" == windows || "$want" == both ]]; then
    command -v x86_64-w64-mingw32-gcc >/dev/null || { echo "x86_64-w64-mingw32-gcc not found (Arch: pacman -S mingw-w64-gcc)" >&2; exit 1; }
    if command -v rustup >/dev/null; then rustup target add x86_64-pc-windows-gnu; fi
    cargo build --release --target x86_64-pc-windows-gnu -p pos-admin -p pos-admin-ui
    mkdir -p "$out/windows"
    cp "$tdir/x86_64-pc-windows-gnu/release/pos-admin.exe" "$tdir/x86_64-pc-windows-gnu/release/pos-admin-gui.exe" "$out/windows/"
    printf '@echo off\r\ncd /d "%%~dp0"\r\necho pos-admin command line. Type  pos-admin help  to see the commands.\r\necho.\r\ncmd /k\r\n' > "$out/windows/Command line here.bat"
fi

if [[ "$want" == linux || "$want" == both ]]; then
    cargo build --release -p pos-admin -p pos-admin-ui
    mkdir -p "$out/linux"
    cp "$tdir/release/pos-admin" "$tdir/release/pos-admin-gui" "$out/linux/"
fi

crlf usb/README-USB.txt "$out/README-USB.txt"
( cd "$out" && find . -type f ! -name SHA256SUMS.txt -print0 | sort -z | xargs -0 sha256sum > SHA256SUMS.txt )

echo
echo "Ready: $out"
du -h "$out"/*/* | sed 's/^/  /'
echo "Copy the folder's contents to the stick. SHA256SUMS.txt lets you check the copy."
