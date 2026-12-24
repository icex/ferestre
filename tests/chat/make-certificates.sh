#!/bin/sh
# make-certificates.sh DIR: a certificate authority for one test run, and a
# certificate of its for the names in sites.py. Never leaves the container.
set -eu
mkdir -p "$1"
cd "$1"
openssl req -x509 -newkey rsa:2048 -nodes -days 30 -keyout ca.key -out ca.pem \
    -subj '/CN=Ferestre chat test' -addext 'keyUsage=critical,keyCertSign' 2>/dev/null
openssl req -newkey rsa:2048 -nodes -keyout site.key -out site.csr -subj '/CN=test' 2>/dev/null
names=
for host in other.example discord.com login.live.com newassets.hcaptcha.com evil.example; do
    names="$names${names:+,}DNS:$host"
done
printf 'subjectAltName=%s\nextendedKeyUsage=serverAuth\n' "$names" >site.ext
openssl x509 -req -in site.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 30 \
    -extfile site.ext -out site.pem 2>/dev/null
