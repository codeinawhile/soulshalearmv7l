#!/usr/bin/env bash
# Whether the WebAssembly plugin layer of a release knows every version of the plugin interfaces
# the plugin SDK of the same commit asks for. A layer built from an older server refuses plugins
# made with the published SDK ("this server lacks the plugin interface ...").
#
#   scripts/release/wasm-layer-versions.sh [<commit>] [<layer tag, branch or commit>]
#
# <commit> is the server's (default HEAD), the layer the release it pins in
# crates/soulshale-plugin-bridge/wasm.txt; `main` instead shows what a layer release now would
# give. Compares the versions in crates/soulshale-abi/snapshots at <commit> and at the server
# commit the layer's Cargo.toml names. Changes nothing; needs curl, and git for the two commits.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
layers=https://raw.githubusercontent.com/hthoene/soulshale-wasm
fail() { echo "error: $*" >&2; exit 1; }

commit="$(git -C "$root" rev-parse --verify "${1:-HEAD}^{commit}")"
layer="${2:-}"
if [[ -z "$layer" ]]; then
    layer="v$(git -C "$root" show "$commit:crates/soulshale-plugin-bridge/wasm.txt" | sed -n 's/^version //p')"
    [[ "$layer" != v ]] || fail "crates/soulshale-plugin-bridge/wasm.txt of $commit pins no layer"
fi

manifest="$(curl -fsSL --retry 3 --max-time 30 "$layers/$layer/Cargo.toml")" || fail "cannot read the Cargo.toml of the layer $layer"
built="$(sed -n 's/^soulshale-abi = .*rev = "\([0-9a-f]\{40\}\)".*/\1/p' <<<"$manifest")"
[[ -n "$built" ]] || fail "the Cargo.toml of the layer $layer names no commit for soulshale-abi"
git -C "$root" cat-file -e "$built^{commit}" 2>/dev/null || git -C "$root" fetch -q origin "$built"

# The interfaces the SDK fetches. `hosting` is for plugins that host plugins, which guests do not.
interfaces="$(git -C "$root" show "$commit:crates/soulshale-plugin/src/raw/mod.rs" \
    | sed -n '/^tables! {/,/^}/s/^ *[a-z_]*: \([a-z_]*\)::.*/\1/p' | grep -vx hosting)"
version() { git -C "$root" show "$1:crates/soulshale-abi/snapshots/$2.snapshot" 2>/dev/null | sed -n 's/^abi //p'; }
behind=()
for i in $interfaces; do
    want="$(version "$commit" "$i")" || fail "$commit has no snapshot of the interface $i"
    have="$(version "$built" "$i" || true)"
    [[ "$(printf '%s\n' "${have:-0}" "$want" | sort -V | head -n 1)" == "$want" ]] \
        || behind+=("soulshale.$i: layer ${have:-none}, SDK $want")
done
if ((${#behind[@]})); then
    printf '%s\n' "${behind[@]}" >&2
    fail "the WebAssembly layer $layer (built from $built) is behind the plugin SDK of $commit:
plugins made with this SDK would not load. In soulshale-wasm set the server commit in Cargo.toml
to the dev commit the release is cut from, run its generator, release the layer and pin it with
scripts/release/pin-layer.sh wasm <version>"
fi
echo "the WebAssembly layer $layer knows every plugin interface of $commit ($(wc -w <<<"$interfaces") compared)"
