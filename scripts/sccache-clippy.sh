#!/bin/sh
# SPDX-License-Identifier: Apache-2.0
# RUSTC_WRAPPER of the CI steps that run clippy: sccache, which keeps clippy's results too.
#
# For workspace crates cargo runs `clippy-driver <path of rustc> <arguments>`. sccache takes the
# path for a second input file and never caches, so it is left out; clippy-driver ignores it.
# Nothing is hidden: lint levels, CLIPPY_ARGS and clippy.toml are in sccache's key, kept warnings
# are printed again, and a failed compile is never kept.
case "${1##*/}:${2##*/}: $* " in
clippy-driver:rustc:*" --crate-name "*)
    driver=$1
    shift 2
    set -- "$driver" "$@"
    ;;
esac
exec sccache "$@"
