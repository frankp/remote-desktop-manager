#!/bin/bash
# Puts the release signing certificate in a keychain of its own, for build.sh to sign with,
# and prints the identity to pass as MACOS_SIGNING_IDENTITY.
#   MACOS_CERTIFICATE=<base64 .p12> MACOS_CERTIFICATE_PASSWORD=<password> \
#     packaging/macos/signing-keychain.sh <keychain path>
# The keychain is added to the search list so codesign finds it; delete it afterwards with
# `security delete-keychain <keychain path>`.
set -euo pipefail
keychain=$1
: "${MACOS_CERTIFICATE:?the base64 .p12}" "${MACOS_CERTIFICATE_PASSWORD:?its password}"

# The keychain's own password only guards it while it exists; nothing else needs it.
password=$(openssl rand -base64 24)
p12=$(mktemp)
trap 'rm -f "$p12"' EXIT
echo "$MACOS_CERTIFICATE" | base64 --decode > "$p12"

security create-keychain -p "$password" "$keychain"
security set-keychain-settings -lut 3600 "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$p12" -f pkcs12 -k "$keychain" -P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null
# Lets codesign use the key without a prompt.
security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
security list-keychains -d user -s "$keychain" $(security list-keychains -d user | tr -d '"')

# The certificate is self-signed, so it is not "valid" to macOS and find-identity without
# -v is needed; its SHA-1 names it exactly.
security find-identity -p codesigning "$keychain" | awk '/\)/ { print $2; exit }'
