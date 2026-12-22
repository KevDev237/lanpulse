#!/bin/zsh
# FR — Construit en local les livrables macOS de LanPulse dans dist/prod (dossier hors git), sur le modèle de
#      tools/release.sh de Sygeh : bundle « LanPulse.app » signé ad hoc avec son agent système, archive .zip,
#      installateur .pkg (qui installe aussi le service) et fichier de sommes SHA256SUMS-<version>.txt. Tauri ne compile pas Windows et Linux depuis un Mac : ces cibles restent
#      construites par .github/workflows/build.yml.
#      Usage : tools/release.sh [arm64] [x64]   (par défaut : l'architecture de cette machine)
# EN — Builds the LanPulse macOS deliverables locally into dist/prod (folder outside git), modelled on Sygeh's
#      tools/release.sh: ad-hoc signed "LanPulse.app" bundle with its system agent, .zip archive,
#      .pkg installer (which also installs the service) and a SHA256SUMS-<version>.txt checksum file. Tauri cannot compile Windows and Linux from a Mac: those targets are
#      still built by .github/workflows/build.yml.
#      Usage: tools/release.sh [arm64] [x64]   (default: this machine's architecture)
set -e
setopt null_glob
export PATH="$HOME/.cargo/bin:/opt/homebrew/bin:$PATH"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/dist/prod"
BUILD="$ROOT/dist/build"
TAURI="$ROOT/src-tauri"
# Espace exigé par architecture ; un build incrémental en demande bien moins (LANPULSE_MIN_FREE_GIB=1).
MIN_FREE_GIB="${LANPULSE_MIN_FREE_GIB:-3}"

[[ "$(uname)" == "Darwin" ]] || { echo "tools/release.sh ne construit que les livrables macOS"; exit 1; }
for tool in codesign ditto pkgbuild python3 rustup npm; do
  command -v "$tool" >/dev/null 2>&1 || { echo "$tool introuvable"; exit 1; }
done

# Trois fichiers portent la version : ils doivent rester identiques
VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$TAURI/tauri.conf.json")"
PACKAGE_VERSION="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$ROOT/package.json")"
CARGO_VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$TAURI/Cargo.toml" | head -1)"
[ -n "$VERSION" ] || { echo "Version introuvable dans tauri.conf.json"; exit 1; }
[[ "$VERSION" == "$PACKAGE_VERSION" && "$VERSION" == "$CARGO_VERSION" ]] || {
  echo "Versions différentes : tauri.conf.json=$VERSION package.json=$PACKAGE_VERSION Cargo.toml=$CARGO_VERSION"; exit 1
}

ARCHS=("$@")
if (( ! ${#ARCHS} )); then
  case "$(uname -m)" in
    arm64) ARCHS=(arm64) ;;
    *) ARCHS=(x64) ;;
  esac
fi

rust_target() { # arch
  case "$1" in
    arm64) echo aarch64-apple-darwin ;;
    x64) echo x86_64-apple-darwin ;;
    *) echo "Architecture inconnue : $1 (arm64 ou x64)" >&2; return 1 ;;
  esac
}

# Tout contrôler avant de compiler : un disque saturé gênerait aussi les autres applications
INSTALLED_TARGETS="$(rustup target list --installed)"
for arch in "${ARCHS[@]}"; do
  target="$(rust_target "$arch")"
  grep -qx "$target" <<< "$INSTALLED_TARGETS" || { echo "Cible absente : rustup target add $target"; exit 1; }
done
FREE_KIB="$(df -k "$ROOT" | awk 'END {print $4}')"
NEEDED_KIB=$(( ${#ARCHS} * MIN_FREE_GIB * 1048576 ))
(( FREE_KIB >= NEEDED_KIB )) || {
  echo "Espace libre insuffisant : $(( FREE_KIB / 1048576 )) Gio, ${#ARCHS} architecture(s) à $MIN_FREE_GIB Gio chacune"; exit 1
}

echo "== LanPulse $VERSION : ${ARCHS[*]} =="
mkdir -p "$BUILD" "$OUT"
[ -d "$ROOT/node_modules/.bin" ] || ( cd "$ROOT" && npm ci --no-audit --no-fund )

for arch in "${ARCHS[@]}"; do
  target="$(rust_target "$arch")"
  echo "-- tauri build $target"
  ( cd "$ROOT" && npm run build -- --target "$target" --bundles app )

  BUNDLE="$TAURI/target/$target/release/bundle/macos/LanPulse.app"
  [ -d "$BUNDLE" ] || { echo "Bundle introuvable : $BUNDLE"; exit 1; }
  STAGE="$BUILD/pkgroot-$arch"
  COMPONENTS="$BUILD/components-$arch.plist"
  ZIP="$OUT/LanPulse-$VERSION-macos-$arch.zip"
  PKG="$OUT/LanPulse-$VERSION-macos-$arch.pkg"
  rm -rf "$STAGE"; mkdir -p "$STAGE"
  rm -f "$ZIP" "$PKG"
  ditto "$BUNDLE" "$STAGE/LanPulse.app"

  # Pas d'attributs étendus dans le paquet ; signature ad hoc (pas de certificat Developer ID) :
  # Gatekeeper demandera une confirmation au premier lancement
  xattr -cr "$STAGE/LanPulse.app"
  codesign --force --deep --sign - "$STAGE/LanPulse.app" 2>/dev/null
  codesign --verify --deep --strict "$STAGE/LanPulse.app"

  echo "-- macos $arch : zip + pkg"
  ( cd "$STAGE" && ditto -c -k --norsrc --noextattr --keepParent "LanPulse.app" "$ZIP" )
  # Paquet non relocalisable : sinon l'installateur met à jour toute copie de LanPulse trouvée
  # sur le disque (un dossier de build, une clé USB) au lieu de /Applications.
  pkgbuild --quiet --analyze --root "$STAGE" "$COMPONENTS"
  /usr/libexec/PlistBuddy -c "Set :0:BundleIsRelocatable false" "$COMPONENTS"
  pkgbuild --quiet --root "$STAGE" --component-plist "$COMPONENTS" --install-location /Applications \
           --identifier cm.lanpulse.app --scripts "$ROOT/installers/macos/scripts" --version "$VERSION" "$PKG"
  # Aucune copie de l'application ne reste dans le dossier de build : le système pourrait la prendre pour la vraie.
  rm -rf "$STAGE" "$COMPONENTS"
done

echo "-- sommes de contrôle"
( cd "$OUT" && shasum -a 256 LanPulse-"$VERSION"-* > "SHA256SUMS-$VERSION.txt" && cat "SHA256SUMS-$VERSION.txt" )
echo "== OK : $OUT =="
