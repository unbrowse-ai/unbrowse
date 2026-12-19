# Sourced by release.sh under set -euo pipefail.
check_notary_profile() {
  # Match package-macos.sh's explicit App Store Connect key precedence.
  if [[ -n "${APPLE_API_KEY:-}" && -n "${APPLE_API_KEY_ID:-}" && -n "${APPLE_API_ISSUER:-}" ]]; then
    return 0
  fi
  export NOTARY_PROFILE="${NOTARY_PROFILE:-unbrowse-notary}"
  local delay
  for delay in 0 5 15; do
    if (( delay )); then sleep "$delay"; fi
    if xcrun notarytool history --keychain-profile "$NOTARY_PROFILE" >/dev/null; then
      echo "NOTARY_PROFILE_OK"
      return 0
    fi
  done
  echo "Apple notarization unavailable after three attempts. Check the configured profile in the logged-in Mac session." >&2
  return 1
}

check_unused_version() {
  local refs file status
  refs=$(git ls-remote origin "refs/tags/$TAG") || return 1
  if [[ -n "$refs" ]]; then
    echo "$TAG already tagged. Check the existing release." >&2
    return 1
  fi
  if (( UPLOAD_R2 )); then
    for file in SHA256SUMS "Unbrowse-$VERSION-macos-arm64.dmg" "Unbrowse-$VERSION-windows-x64-setup.exe" \
        "unbrowse_${VERSION}_amd64.deb" "unbrowse_${VERSION}_arm64.deb"; do
      status=$(curl -sSI --max-time 30 -o /dev/null -w '%{http_code}' "https://unbrowse.ai/releases/$TAG/$file") || return 1
      if [[ "$status" != 404 ]]; then
        echo "Cannot confirm $TAG/$file is unused (HTTP $status). Check the existing rollout." >&2
        return 1
      fi
    done
  fi
}

verify_downloads() {
  local base="https://unbrowse.ai/releases/$TAG" digest name actual
  curl -fsSL --max-time 120 "$base/SHA256SUMS" | cmp - "$OUT/SHA256SUMS" || return 1
  while read -r digest name; do
    actual=$(curl -fsSL --max-time 300 "$base/$name" | shasum -a 256) || return 1
    if [[ "${actual%% *}" != "$digest" ]]; then
      echo "Checksum mismatch for $name" >&2
      return 1
    fi
    echo "DOWNLOAD_OK $name"
  done < "$OUT/SHA256SUMS"
}

# One immutable marker per version. A slow, older upload cannot replace a newer release.
publish_verified() {
  verify_downloads || return 1
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put \
    "unbrowse-downloads/verified/$TAG" --file "$OUT/SHA256SUMS" --content-type "text/plain; charset=utf-8" --remote
}
