#!/bin/bash
# Entrypoint of the GitHub Action.  The runner passes the inputs of action.yml
# in INPUT_INPUT, INPUT_OUTPUT and INPUT_ARGS.

set -euo pipefail

if [[ -z "${INPUT_INPUT:-}" ]]; then
    echo "::error::The 'input' action parameter is required." >&2
    exit 1
fi

if [[ -z "${INPUT_OUTPUT:-}" ]]; then
    echo "::error::The 'output' action parameter is required." >&2
    exit 1
fi

# xargs splits at spaces and line ends, follows quotes and backslashes, and
# expands nothing.  It fails when a quote is not closed.
split="$(mktemp)"
xargs -r printf '%s\0' <<< "${INPUT_ARGS:-}" > "${split}"
mapfile -d '' -t args < "${split}"

extension="${INPUT_OUTPUT##*.}"
extension="${extension,,}"
case "${extension}" in
    png | jpg | jpeg | bmp | svg)
        command=(wkhtmltoimage --format "${extension}")
        ;;
    *)
        command=(wkhtmltopdf)
        ;;
esac

exec "${command[@]}" "${args[@]}" "${INPUT_INPUT}" "${INPUT_OUTPUT}"
