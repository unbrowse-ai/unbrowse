set -euo pipefail
source scripts/local-ci/release_checks.sh
TAG=v13.23.0-rc.10
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
echo example > "$OUT/SHA256SUMS"
verify_downloads() { return 1; }
npx() { echo "$*" >> "$OUT/events"; }
if ! declare -F publish_verified >/dev/null; then echo "No verified release publication"; exit 1; fi
if publish_verified || test -e "$OUT/events"; then exit 1; fi
verify_downloads() { echo verified >> "$OUT/events"; }
publish_verified
test "$(head -1 "$OUT/events")" = verified
grep -F "put unbrowse-downloads/verified/$TAG --file $OUT/SHA256SUMS" "$OUT/events"
grep -x '  publish_verified' scripts/local-ci/release.sh
echo VERIFIED_INSTALLER_OK
