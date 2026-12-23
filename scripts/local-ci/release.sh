#!/usr/bin/env bash
# Local Mac release-cut pipeline (no GitHub Actions required):
#   1. Enforces a passing full local-ci receipt for the target commit SHA (or runs `scripts/local-ci/run.py --all`).
#   2. Builds all 4 OS installers in an isolated detached worktree:
#        - macOS arm64 DMG (Developer ID signed, Apple notarized, stapled, MAC_INSTALL_E2E_OK)
#        - Linux amd64 .deb & arm64 .deb (via cargo-zigbuild + zig + build_deb.py)
#        - Windows x64 NSIS setup.exe (via cargo-zigbuild + nasm + zig + makensis)
#   3. Generates SHA256SUMS and uploads all artifacts to Cloudflare R2 (unbrowse-downloads/v<version>/).
#   4. Optionally creates the private GitHub prerelease (--private-gh-release) and/or deploys unbrowse-landing.
#
# Usage:
#   scripts/local-ci/release.sh <version> [--ref <git-ref>] [--skip-ci] [--private-gh-release] [--no-r2]
set -euo pipefail

if [ $# -lt 1 ]; then
  echo "usage: $0 <version> [--ref <git-ref>] [--skip-ci] [--private-gh-release] [--no-r2]" >&2
  exit 2
fi

VERSION="$1"
shift
REF="HEAD"
SKIP_CI=0
PRIVATE_GH=0
UPLOAD_R2=1

while [ $# -gt 0 ]; do
  case "$1" in
    --ref) REF="$2"; shift 2 ;;
    --skip-ci) SKIP_CI=1; shift ;;
    --private-gh-release) PRIVATE_GH=1; shift ;;
    --no-r2) UPLOAD_R2=0; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

ROOT=$(git rev-parse --show-toplevel)
SHA=$(git rev-parse "$REF")
TAG="v$VERSION"
SCRIPT_DIR="$ROOT/scripts/local-ci"

export PATH="$HOME/tools/zig-aarch64-macos-0.17.0:$HOME/.local/zig:$HOME/.local/opt/nasm/bin:$HOME/.local/opt/makensis/bin:$HOME/.local/bin:$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
export NSISDIR="${NSISDIR:-$HOME/.local/opt/makensis/share/nsis}"

source "$SCRIPT_DIR/release_checks.sh"
if (( UPLOAD_R2 || PRIVATE_GH )); then check_unused_version; fi
check_notary_profile

if [ "$SKIP_CI" -eq 0 ]; then
  echo "=== 1. Verify local CI receipt for $SHA ==="
  if ! python3 -I "$SCRIPT_DIR/run.py" --verify-receipt "$SHA"; then
    echo "No passing full local-ci receipt for $SHA — running local-ci --all now..."
    python3 -I "$SCRIPT_DIR/run.py" --all
    python3 -I "$SCRIPT_DIR/run.py" --verify-receipt "$SHA"
  fi
fi

WT=$(mktemp -d "${TMPDIR:-/tmp}/unbrowse-release-${VERSION}.XXXXXX")
cleanup() {
  git -C "$ROOT" worktree remove --force "$WT" >/dev/null 2>&1 || rm -rf "$WT"
}
trap cleanup EXIT

echo "=== 2. Prepare isolated worktree at $SHA ==="
git -C "$ROOT" worktree add --detach "$WT" "$SHA"
OUT="$WT/release-out"
CROSS="$WT/cross-out"
mkdir -p "$OUT" "$CROSS"

(cd "$WT/unbrowse-node" && sh scripts/apply-tls-patch.sh)
python3 -I "$WT/.github/scripts/patch_zig_std.py"

echo "=== 3. Stamp version $VERSION ==="
(
  cd "$WT/unbrowse-node"
  sed -i.bak "s/^version = \".*\"/version = \"$VERSION\"/" Cargo.toml && rm Cargo.toml.bak
  cargo metadata --no-deps --offline --format-version 1 | python3 -c '
import json, re, sys
version = sys.argv[1]
ours = {p["name"] for p in json.load(sys.stdin)["packages"] if p["version"] == version}
lock = open("Cargo.lock").read()
entry = re.compile(r"(\[\[package\]\]\nname = \"([^\"]+)\"\nversion = \")[^\"]+(\"\n)(?!source = )")
new = entry.sub(lambda m: m.group(1) + version + m.group(3) if m.group(2) in ours else m.group(0), lock)
open("Cargo.lock", "w", newline="\n").write(new)
' "$VERSION"
)

echo "=== 4. Build, sign, notarize, and verify macOS arm64 DMG ==="
(cd "$WT/unbrowse-node" && UNBROWSE_DEFAULT_CHAIN=arc-mainnet UNBROWSE_RELEASE=1 cargo build --release --locked --bin unbrowse-node --bin unb)
(cd "$WT/unbrowse-browser/cli" && CARGO_HTTP_MULTIPLEXING=false cargo build --release --locked)
(cd "$WT/unbrowse-node/window" && zig build app -Doptimize=ReleaseSafe -Dcpu=baseline -Dversion="${VERSION%%-*}")

IDENTITY="${MACOS_SIGN_IDENTITY:-$(security find-identity -v -p codesigning | grep -o '"Developer ID Application: [^"]*"' | head -n 1 | tr -d '"')}"
test -n "$IDENTITY" || { echo "No Developer ID Application signing identity found" >&2; exit 1; }
export MACOS_SIGN_IDENTITY="$IDENTITY"
check_notary_profile
export CHANNEL="production"

(cd "$WT" && sh .github/scripts/package-macos.sh "$VERSION" "$OUT")
(cd "$WT" && sh unbrowse-node/scripts/install-e2e.sh --dmg "$OUT/Unbrowse-$VERSION-macos-arm64.dmg")
rm -rf "$WT/unbrowse-node/target/release" "$WT/unbrowse-browser/cli/target/release"

echo "=== 5. Cross-compile unbrowse-window (Linux x64, Linux arm64, Windows x64) ==="
(
  cd "$WT/unbrowse-node/window"
  zig build -Dtarget=x86_64-linux-gnu -Doptimize=ReleaseSafe -Dcpu=baseline --prefix "$CROSS/window-linux-x64"
  zig build -Dtarget=aarch64-linux-gnu -Doptimize=ReleaseSafe -Dcpu=baseline --prefix "$CROSS/window-linux-arm64"
  ZIG_WIN_CACHE=$(mktemp -d)
  trap 'rm -rf "$ZIG_WIN_CACHE"' EXIT
  ZIG_GLOBAL_CACHE_DIR="$ZIG_WIN_CACHE" zig build -Dtarget=x86_64-windows-gnu -Doptimize=ReleaseSafe -Dcpu=baseline --prefix "$CROSS/window-win32-x64"
)

build_linux() {
  local arch="$1" triple="$2" proc="$3" deb_arch="$4"
  echo "=== 6. Build Linux $arch ==="
  mkdir -p "$CROSS/linux-$arch"
  (
    cd "$WT/unbrowse-node"
    UNBROWSE_DEFAULT_CHAIN=arc-mainnet UNBROWSE_RELEASE=1 CMAKE_SYSTEM_NAME=Linux CMAKE_SYSTEM_PROCESSOR="$proc" \
      cargo zigbuild --release --locked --target "${triple}.2.35" --bin unbrowse-node --bin unb
    cp "target/$triple/release/unbrowse-node" "target/$triple/release/unb" "$CROSS/linux-$arch/"
    rm -rf "target/$triple"
  )
  (
    cd "$WT/unbrowse-browser/cli"
    CMAKE_SYSTEM_NAME=Linux CMAKE_SYSTEM_PROCESSOR="$proc" \
      cargo zigbuild --release --locked --target "${triple}.2.35"
    cp "target/$triple/release/agent-browser" "$CROSS/linux-$arch/"
    rm -rf "target/$triple"
  )
  python3 -I "$SCRIPT_DIR/build_deb.py" \
    --version "$VERSION" \
    --arch "$deb_arch" \
    --bin-dir "$CROSS/linux-$arch" \
    --window-bin "$CROSS/window-linux-$arch/bin/unbrowse-window" \
    --out "$OUT/unbrowse_${VERSION}_${deb_arch}.deb"
}

build_linux x64 x86_64-unknown-linux-gnu x86_64 amd64
build_linux arm64 aarch64-unknown-linux-gnu aarch64 arm64

echo "=== 7. Build Windows x64 NSIS setup.exe ==="
export ZIG_GLOBAL_CACHE_DIR="$WT/zig-win-cache"
mkdir -p "$ZIG_GLOBAL_CACHE_DIR/z"
mkdir -p "$CROSS/win32-x64"
(
  cd "$WT/unbrowse-node"
  UNBROWSE_DEFAULT_CHAIN=arc-mainnet UNBROWSE_RELEASE=1 CMAKE_SYSTEM_NAME=Windows CMAKE_SYSTEM_PROCESSOR=x86_64 \
    cargo zigbuild --release --locked --target x86_64-pc-windows-gnu --bin unbrowse-node --bin unb
  cp target/x86_64-pc-windows-gnu/release/unbrowse-node.exe target/x86_64-pc-windows-gnu/release/unb.exe "$CROSS/win32-x64/"
  rm -rf target/x86_64-pc-windows-gnu
)
(
  cd "$WT/unbrowse-browser/cli"
  CMAKE_SYSTEM_NAME=Windows CMAKE_SYSTEM_PROCESSOR=x86_64 \
    cargo zigbuild --release --locked --target x86_64-pc-windows-gnu
  cp target/x86_64-pc-windows-gnu/release/agent-browser.exe "$CROSS/win32-x64/"
  rm -rf target/x86_64-pc-windows-gnu
)
cp "$CROSS/window-win32-x64/bin/unbrowse-window.exe" "$WT/README.md" "$CROSS/win32-x64/"
NSIS_STAGE=$(mktemp -d)
cp "$WT/.github/installers/windows/unbrowse.nsi" "$WT/.github/installers/windows/unbrowse.ico" "$NSIS_STAGE/"
(cd "$NSIS_STAGE" && makensis -V2 -WX -DVERSION="$VERSION" -DNUMERIC="${VERSION%%-*}.0" -DPROGRAMS="$CROSS/win32-x64" -DOUTFILE="$OUT/Unbrowse-$VERSION-windows-x64-setup.exe" unbrowse.nsi)
rm -rf "$NSIS_STAGE"

echo "=== 8. Generate SHA256SUMS ==="
(
  cd "$OUT"
  shasum -a 256 \
    "Unbrowse-$VERSION-macos-arm64.dmg" \
    "Unbrowse-$VERSION-windows-x64-setup.exe" \
    "unbrowse_${VERSION}_amd64.deb" \
    "unbrowse_${VERSION}_arm64.deb" > SHA256SUMS
  cat SHA256SUMS
)

if [ "$UPLOAD_R2" -eq 1 ]; then
  check_unused_version
  echo "=== 9. Upload to Cloudflare R2 (unbrowse-downloads/$TAG/) ==="
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put "unbrowse-downloads/$TAG/Unbrowse-$VERSION-macos-arm64.dmg" --file "$OUT/Unbrowse-$VERSION-macos-arm64.dmg" --content-type "application/x-apple-diskimage" --remote
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put "unbrowse-downloads/$TAG/Unbrowse-$VERSION-windows-x64-setup.exe" --file "$OUT/Unbrowse-$VERSION-windows-x64-setup.exe" --content-type "application/vnd.microsoft.portable-executable" --remote
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put "unbrowse-downloads/$TAG/unbrowse_${VERSION}_amd64.deb" --file "$OUT/unbrowse_${VERSION}_amd64.deb" --content-type "application/vnd.debian.binary-package" --remote
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put "unbrowse-downloads/$TAG/unbrowse_${VERSION}_arm64.deb" --file "$OUT/unbrowse_${VERSION}_arm64.deb" --content-type "application/vnd.debian.binary-package" --remote
  NODE_OPTIONS=--dns-result-order=ipv4first npx wrangler r2 object put "unbrowse-downloads/$TAG/SHA256SUMS" --file "$OUT/SHA256SUMS" --content-type "text/plain; charset=utf-8" --remote
  publish_verified
fi

if [ "$PRIVATE_GH" -eq 1 ]; then
  echo "=== 10. Create private GitHub prerelease $TAG on unbrowse-ai/unbrowse-core ==="
  (
    cd "$OUT"
    cp "Unbrowse-$VERSION-macos-arm64.dmg" Unbrowse-macos-arm64.dmg
    cp "Unbrowse-$VERSION-windows-x64-setup.exe" Unbrowse-windows-x64-setup.exe
    cp "unbrowse_${VERSION}_amd64.deb" unbrowse_amd64.deb
    cp "unbrowse_${VERSION}_arm64.deb" unbrowse_arm64.deb
    gh release create "$TAG" \
      --repo unbrowse-ai/unbrowse-core \
      --target "$SHA" \
      --prerelease \
      --title "$TAG (RC)" \
      --notes "Local Mac release cut from \`staging\` @ \`${SHA:0:9}\` (verified by \`scripts/local-ci/run.py --all\`)." \
      "Unbrowse-$VERSION-macos-arm64.dmg" Unbrowse-macos-arm64.dmg \
      "Unbrowse-$VERSION-windows-x64-setup.exe" Unbrowse-windows-x64-setup.exe \
      "unbrowse_${VERSION}_amd64.deb" unbrowse_amd64.deb \
      "unbrowse_${VERSION}_arm64.deb" unbrowse_arm64.deb \
      SHA256SUMS
  )
fi

echo "LOCAL_RELEASE_OK $TAG ($SHA)"
