#!/usr/bin/env bash
# Regenerates the S/MIME and OpenPGP test vectors with independent implementations
# (OpenSSL 3.x `cms`, GnuPG 2.4), so the Rust code is checked against real-world output and not
# only against itself. Every key here is a throw-away test key: never use it for real mail.
#
#   bash testdata/crypto/generate.sh        (needs openssl >= 3.4, gpg >= 2.2 and python on PATH)
set -euo pipefail
cd "$(dirname "$0")"
rm -rf smime pgp
mkdir -p smime pgp
S=smime
export MSYS_NO_PATHCONV=1

# ---- S/MIME: a CA, leaf certificates, signed and encrypted messages ----------------------------
openssl req -x509 -newkey rsa:2048 -nodes -keyout $S/ca.key -out $S/ca.pem -days 7300 \
  -subj "/CN=VietMail Test Root CA" -addext "basicConstraints=critical,CA:TRUE" \
  -addext "keyUsage=critical,keyCertSign,cRLSign" -not_before 20200101000000Z -not_after 20400101000000Z

leaf() { # name keyspec email eku not_before not_after
  local name=$1 keyspec=$2 email=$3 eku=$4 nb=$5 na=$6
  openssl req -new -newkey "$keyspec" -nodes -keyout $S/$name.key -out $S/$name.csr -subj "/CN=$name/emailAddress=$email"
  printf 'basicConstraints=CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=%s\nsubjectAltName=email:%s\nsubjectKeyIdentifier=hash\n' \
    "$eku" "$email" > $S/$name.ext
  openssl x509 -req -in $S/$name.csr -CA $S/ca.pem -CAkey $S/ca.key -CAcreateserial -extfile $S/$name.ext \
    -not_before "$nb" -not_after "$na" -sha256 -out $S/$name.pem
  openssl pkcs8 -topk8 -nocrypt -in $S/$name.key -outform DER -out $S/$name.key.der
  openssl x509 -in $S/$name.pem -outform DER -out $S/$name.der
  rm -f $S/$name.csr $S/$name.ext
}
leaf alice   rsa:2048       alice@example.com emailProtection 20250101000000Z 20350101000000Z
leaf bob     rsa:2048       bob@example.com   emailProtection 20250101000000Z 20350101000000Z
leaf weak    rsa:1024       weak@example.com  emailProtection 20250101000000Z 20350101000000Z
leaf old     rsa:2048       old@example.com   emailProtection 20200101000000Z 20210101000000Z
leaf noeku   rsa:2048       noeku@example.com serverAuth      20250101000000Z 20350101000000Z
openssl ecparam -name prime256v1 -out $S/p256.param
leaf carol   ec:$S/p256.param carol@example.com emailProtection 20250101000000Z 20350101000000Z
openssl x509 -in $S/ca.pem -outform DER -out $S/ca.der
rm -f $S/ca.srl $S/p256.param

# The MIME entity that gets signed / encrypted (CRLF line ends, as on the wire).
printf 'Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\nXin chào Bob, đây là thư đã ký.\r\n' > $S/entity.txt

headers() { printf 'From: %s\r\nTo: bob@example.com\r\nSubject: %s\r\nDate: Tue, 01 Dec 2026 10:00:00 +0700\r\nMessage-ID: <%s@example.com>\r\n' "$1" "$2" "$3"; }
sign() { # name signer md [extra]
  local name=$1 signer=$2 md=$3; shift 3
  { headers "$signer@example.com" "$name" "$name"; openssl cms -sign -in $S/entity.txt -signer $S/$signer.pem -inkey $S/$signer.key -md "$md" -crlfeol "$@"; } > $S/$name.eml
}
sign signed-alice      alice sha256
sign signed-carol      carol sha256
sign signed-sha1       alice sha1
sign signed-md5        alice md5
sign signed-weak-rsa   weak  sha256
sign signed-old        old   sha256
sign signed-noeku      noeku sha256
sign signed-opaque     alice sha256 -nodetach

encrypt() { # name cipher
  { headers alice@example.com "$1" "$1"; openssl cms -encrypt -in $S/entity.txt "-$2" -recip $S/bob.pem -crlfeol; } > $S/$1.eml
}
encrypt enveloped-cbc aes256
encrypt auth-enveloped-gcm aes-256-gcm
encrypt enveloped-3des des3
# Streaming output: BER with indefinite lengths and chunked OCTET STRINGs (as NSS/Thunderbird send).
openssl cms -encrypt -stream -aes256 -in $S/entity.txt -recip $S/bob.pem -outform DER -out $S/enveloped-stream.ber
openssl cms -sign -stream -nodetach -in $S/entity.txt -signer $S/alice.pem -inkey $S/alice.key -md sha256 -outform DER -out $S/signed-opaque-stream.ber

# Windows builds of openssl write stdout in text mode (LF -> CRLF on top of -crlfeol): collapse
# the doubled CR so every message has plain CRLF line ends. Then derive the tampered copy (one
# character of the signed text changed after signing).
python - "$S" <<'PY'
import glob, sys
for f in glob.glob(sys.argv[1] + "/*.eml"):
    d = open(f, "rb").read().replace(b"\r\r\n", b"\r\n")
    open(f, "wb").write(d)
d = open(sys.argv[1] + "/signed-alice.eml", "rb").read()
open(sys.argv[1] + "/signed-tampered.eml", "wb").write(d.replace("Bob, đây".encode(), "Bob! đây".encode()))
PY
for f in signed-alice signed-opaque; do openssl cms -verify -in $S/$f.eml -CAfile $S/ca.pem -out $S/verify.tmp; done
rm -f $S/verify.tmp

# The password goes through a UTF-8 file: on Windows a command-line argument reaches OpenSSL in
# the ANSI code page, which turns the Vietnamese letters into '?'.
printf '%s
' 'mật-khẩu-thử' > $S/p12-password.tmp
for n in alice carol; do
  openssl pkcs12 -export -in $S/$n.pem -inkey $S/$n.key -name "$n" -out $S/$n.p12 -passout file:$S/p12-password.tmp
done
rm -f $S/p12-password.tmp
rm -f $S/*.key

# ---- OpenPGP: GnuPG keys and messages ------------------------------------------------------------
P=pgp
GH=$(mktemp -d)
trap 'gpgconf --homedir "$GH" --kill all >/dev/null 2>&1 || true; rm -rf "$GH"' EXIT
g() { gpg --homedir "$GH" --batch --yes --pinentry-mode loopback --passphrase '' "$@"; }
# Alice: the Gpg4win default (Ed25519 signing, Curve25519 encryption). Bob: RSA 2048.
g --quick-gen-key 'Alice <alice@example.com>' ed25519 sign 2035-01-01
AFP=$(g --list-keys --with-colons alice@example.com | awk -F: '/^fpr/ {print $10; exit}')
g --quick-add-key "$AFP" cv25519 encr 2035-01-01
g --quick-gen-key 'Bob <bob@example.com>' rsa2048 sign 2035-01-01
BFP=$(g --list-keys --with-colons bob@example.com | awk -F: '/^fpr/ {print $10; exit}')
g --quick-add-key "$BFP" rsa2048 encr 2035-01-01
g --quick-gen-key 'Weak <weak@example.com>' rsa1024 sign 2035-01-01
g --armor --export alice@example.com > $P/alice.pub.asc
g --armor --export weak@example.com > $P/weak.pub.asc
g --armor --export bob@example.com > $P/bob.pub.asc
g --armor --export-secret-keys alice@example.com > $P/alice.sec.asc
g --armor --export-secret-keys bob@example.com > $P/bob.sec.asc

cp $S/entity.txt $P/entity.txt
# Detached signatures over the MIME entity (PGP/MIME multipart/signed, RFC 3156 section 5).
g --local-user alice@example.com --digest-algo SHA256 --armor --detach-sign -o $P/entity.alice.sig $P/entity.txt
g --local-user bob@example.com --digest-algo SHA1 --armor --detach-sign -o $P/entity.bob-sha1.sig $P/entity.txt
g --local-user weak@example.com --digest-algo SHA256 --armor --detach-sign -o $P/entity.weak.sig $P/entity.txt
# Signed and encrypted to Bob and Alice (RFC 3156 section 6.2, combined method).
g --local-user alice@example.com --trust-model always --armor --sign --encrypt \
  -r bob@example.com -r alice@example.com -o $P/entity.alice-to-bob.asc $P/entity.txt
echo "fingerprints: alice=$AFP bob=$BFP" > $P/fingerprints.txt
echo done
