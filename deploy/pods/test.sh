#!/bin/bash
# All backend tests against a finished image: bash deploy/pods/test.sh IMAGE
#
# It ends with 0 only if everything passed. The checks are those of two-copies.sh, which also tries every API call.
set -euo pipefail
cd "$(dirname "$0")/../.."
image="${1:?which image? bash deploy/pods/test.sh IMAGE}"
docker image inspect "$image" > /dev/null 2>&1 || docker pull -q "$image"
log=$(mktemp)
trap 'rm -f "$log"' EXIT
bash deploy/pods/two-copies.sh "$image" 2>&1 | tee "$log"
passed=$(grep -c '^  ok ' "$log" || true)
if [ "$passed" -lt 150 ] || grep -q '^  FAIL' "$log" || ! grep -qx 'All parts passed.' "$log"; then
  echo "FAILED: only $passed checks passed, and there are more than 150"
  exit 1
fi
echo "$passed checks passed"
