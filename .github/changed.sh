#!/bin/bash
# changed.sh NAME PATTERN [NAME PATTERN...]: writes NAME=true for GitHub when a file that matches PATTERN changed.
# It needs the whole history (fetch-depth: 0).
set -euo pipefail
# A pull request is checked out as merged with its target, so its first parent is the target. A push to main is compared
# with what main was before it.
base=$(git rev-parse HEAD^1)
if [ "${GITHUB_EVENT_NAME:-}" = push ] && git cat-file -e "$BEFORE^{commit}" 2> /dev/null; then base=$BEFORE; fi
files=$(git diff --name-only --no-renames "$base" HEAD)
while [ $# -gt 0 ]; do
  if found=$(grep -E "$2" <<< "$files"); then
    echo "$1=true" >> "${GITHUB_OUTPUT:-/dev/stdout}"
    echo "$1: $(wc -l <<< "$found") files, such as $(head -3 <<< "$found" | tr '\n' ' ')"
  else
    echo "$1: nothing changed"
  fi
  shift 2
done
