#!/bin/bash
set -euo pipefail

sparkle_bin="$1"
dmg="$2"
download_prefix="$3"
: "${SPARKLE_PRIVATE_KEY:?Set the Sparkle private key}"

# Refuse to publish a feed the bundled app cannot verify.
public_key="$(swift - <<'SWIFT'
import CryptoKit
import Foundation

guard let secret = ProcessInfo.processInfo.environment["SPARKLE_PRIVATE_KEY"],
      let seed = Data(base64Encoded: secret.trimmingCharacters(in: .whitespacesAndNewlines)),
      let key = try? Curve25519.Signing.PrivateKey(rawRepresentation: seed) else {
    FileHandle.standardError.write(Data("Invalid Sparkle private key\n".utf8))
    exit(1)
}
print(key.publicKey.rawRepresentation.base64EncodedString())
SWIFT
)"
if [[ "$public_key" != "${SPARKLE_PUBLIC_KEY:?Set the Sparkle public key}" ]]; then
    echo "The Sparkle signing key does not match the public key in the app." >&2
    exit 1
fi

appcast_dir="$(dirname "$dmg")"
rm -f "$appcast_dir/appcast.xml"
printf '%s\n' "$SPARKLE_PRIVATE_KEY" | "$sparkle_bin/generate_appcast" \
    --ed-key-file - --maximum-deltas 0 --embed-release-notes \
    --download-url-prefix "$download_prefix/" "$appcast_dir"
test -s "$appcast_dir/appcast.xml"
