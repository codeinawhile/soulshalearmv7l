#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# The release of the tool `soulshale-wasm` the guides install: every `cargo install` line with
# soulshale-wasm-pack names the tag of the WebAssembly layer this server pins
# (crates/soulshale-plugin-bridge/wasm.txt). A server refuses plugins of a newer tool that use
# what its layer does not know.
#
#   scripts/release/wasm-tool-tag.sh           writes the tag into every line (pin-layer.sh does)
#   scripts/release/wasm-tool-tag.sh --check   fails when a line names another tag, or none
#   scripts/release/wasm-tool-tag.sh --test    tests both on a copy
set -euo pipefail
script="$(realpath "$0")"
cd "${WASM_TOOL_ROOT:-$(dirname "$script")/../..}"
pin=crates/soulshale-plugin-bridge/wasm.txt

if [ "${1:-}" = --test ]; then
    copy="$(mktemp -d)"
    trap 'rm -rf "$copy"' EXIT
    git init -q "$copy"
    mkdir -p "$copy/${pin%/*}"
    printf '# version 9\nversion 1.2.3\n' >"$copy/$pin"
    line='cargo install --locked --git https://github.com/hthoene/soulshale-wasm'
    printf '%s\n' "   $line soulshale-wasm-pack" "$line --tag v1.2.2 soulshale-wasm-pack   # it" >"$copy/a.md"
    git -C "$copy" add .
    tag() { WASM_TOOL_ROOT="$copy" bash "$script" "$@"; }
    if tag --check >/dev/null 2>&1; then
        echo "wasm-tool-tag: old tags pass the check" >&2
        exit 1
    fi
    tag
    tag --check
    printf '%s\n' "   $line --tag v1.2.3 soulshale-wasm-pack" "$line --tag v1.2.3 soulshale-wasm-pack   # it" \
        | diff - "$copy/a.md"
    exit
fi

version="$(sed -n 's/^version //p' "$pin")"
[ -n "$version" ]
install='cargo install .*soulshale-wasm-pack'
if [ "${1:-}" = --check ]; then
    if git grep -nE "$install" -- '*.md' ':!CHANGELOG.md' | grep -vF -- "--tag v$version soulshale-wasm-pack"; then
        echo "wasm-tool-tag: these lines have to install --tag v$version, the layer $pin names:" >&2
        echo "run scripts/release/wasm-tool-tag.sh" >&2
        exit 1
    fi
    exit
fi
git grep -lE "$install" -- '*.md' ':!CHANGELOG.md' | while read -r file; do
    sed -i -E "/$install/s/( --tag [^ ]+)? soulshale-wasm-pack/ --tag v$version soulshale-wasm-pack/" "$file"
done
