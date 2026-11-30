#!/bin/bash
# One-time setup: creates the self-signed "WayFold Local Signing" certificate in the login keychain.
# package-app.sh signs with it, so every build keeps the same designated requirement
# (identifier + certificate) and macOS keeps WayFold's privacy permissions across updates.
# With --ci it also writes the base64 .p12 and its password (files only you can read) for the
# GitHub secrets WAYFOLD_SIGN_P12 and WAYFOLD_SIGN_P12_PASSWORD, so release.yml signs the same way.
set -euo pipefail

name="WayFold Local Signing"
keychain="$HOME/Library/Keychains/login.keychain-db"
openssl=/usr/bin/openssl # LibreSSL: its .p12 files are the kind `security import` reads

trusted() { ids="$(security find-identity -v -p codesigning)"; grep -qF "\"$name\"" <<<"$ids"; }
trust() {
  echo "macOS now asks for your password once, to trust the certificate for code signing."
  security add-trusted-cert -r trustRoot -p codeSign -k "$keychain" "$1"
  trusted || { echo "The certificate is not trusted for code signing; package-app.sh falls back to ad-hoc." >&2; exit 1; }
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if trusted; then
  echo "\"$name\" already exists and is trusted. Nothing to do."
  # The private key cannot be exported by name from the command line, so --ci only explains how.
  [ "${1:-}" = "--ci" ] && cat <<EOF
No secret files written: the certificate already exists. For the CI secrets:
  1. Keychain Access > login > My Certificates > right-click "$name" > Export... as wayfold.p12
  2. base64 -i ~/Desktop/wayfold.p12 | gh secret set WAYFOLD_SIGN_P12
     gh secret set WAYFOLD_SIGN_P12_PASSWORD   (asks for the export password)
  3. Keep the .p12 and its password in a password manager, then delete the file.
EOF
  exit 0
fi
# Present but untrusted (e.g. the password prompt was cancelled): trust it, never make a second one,
# or codesign finds two identities with the same name.
if security find-certificate -c "$name" -p "$keychain" > "$work/cert.pem" 2>/dev/null; then
  trust "$work/cert.pem"
  echo "Done. scripts/package-app.sh now signs with \"$name\"."
  exit 0
fi

cat > "$work/cfg" <<EOF
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=$name
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
EOF
$openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$work/cfg" \
  -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
pass="$($openssl rand -hex 16)"
$openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" -out "$work/id.p12" -passout "pass:$pass"

security import "$work/id.p12" -k "$keychain" -P "$pass" -T /usr/bin/codesign
trust "$work/cert.pem"

if [ "${1:-}" = "--ci" ]; then
  out="$(mktemp -d "$HOME/wayfold-signing-secrets.XXXX")"
  chmod 700 "$out"
  (umask 077; base64 -i "$work/id.p12" > "$out/WAYFOLD_SIGN_P12"; echo "$pass" > "$out/WAYFOLD_SIGN_P12_PASSWORD")
  echo "CI secrets written to $out (one file per secret). Delete the folder once they are in GitHub."
fi
echo "Done. scripts/package-app.sh now signs with \"$name\"."
