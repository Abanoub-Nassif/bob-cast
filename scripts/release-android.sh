#!/usr/bin/env bash
# Publish the Android app as an official GitHub release with the APK as the only asset.
#
#   scripts/release-android.sh path/to/BobCast-1.1.2.apk [tag]
#
# The asset is renamed BobCast-<version>.apk, which is the exact file name the
# download page links to, so run this before the page commit goes out.
set -euo pipefail

APK="${1:?usage: scripts/release-android.sh <apk> [tag]}"
TAG="${2:-v1.1.2}"
REPO="Abanoub-Nassif/bob-cast"
VERSION="${TAG#v}"
ASSET="BobCast-${VERSION}.apk"

[ -f "$APK" ] || { echo "no such file: $APK" >&2; exit 1; }
case "$(head -c2 "$APK")" in
  PK) ;;
  *) echo "$APK is not a zip/apk" >&2; exit 1 ;;
esac

SHA="$(sha256sum "$APK" | cut -d' ' -f1)"
BYTES="$(stat -c%s "$APK")"
MB="$(awk -v b="$BYTES" 'BEGIN{printf "%.1f", b/1048576}')"

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp "$APK" "$STAGE/$ASSET"

NOTES="$STAGE/notes.md"
cat > "$NOTES" <<EOF
Bob Cast ${VERSION} for Android.

### What the app does

- **Receive**: the phone shows the screen of any device that casts with Google Cast, the way a TV does
- **Send**: the phone sends its own screen to any device running Bob Cast on the same Wi-Fi

### Tested on

Android 13 on an emulator only. It has not been run on a real phone yet.

### Install

1. Download \`${ASSET}\` (${MB} MB)
2. Open it on the phone and allow installing from outside the store once
3. Open **Bob Cast** and pick «استقبال كشاشة», «ابعت شاشتي» or «تسجيل الشاشة»

The phone and the computer have to be on the same Wi-Fi.

### Checksum

\`\`\`
sha256  ${SHA}
\`\`\`

Package \`com.abanoub.bobcast\`. Source is MIT.
EOF

echo "asset   $ASSET"
echo "size    ${MB} MB (${BYTES} bytes)"
echo "sha256  ${SHA}"
echo
echo "== publishing ${TAG} to ${REPO}"
gh release create "$TAG" "$STAGE/$ASSET" \
  --repo "$REPO" \
  --title "Bob Cast ${VERSION} — Android receiver + send screen" \
  --notes-file "$NOTES" \
  --latest

echo "== done"
gh release view "$TAG" --repo "$REPO" --json name,tagName,isPrerelease,isDraft,url \
  --jq '"\(.name) | \(.tagName) | prerelease=\(.isPrerelease) draft=\(.isDraft) | \(.url)"'
echo "asset url: https://github.com/${REPO}/releases/download/${TAG}/${ASSET}"
