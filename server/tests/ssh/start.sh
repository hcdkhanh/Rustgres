# Makes keys with the programs that people use, and serves SSH on several ports.
#   /keys/<kind>-<format>.plain    a private key of the user `ana`
#   /keys/<kind>-<format>.locked   the same kind, encrypted with the passphrase
#   /keys/passphrase               that passphrase
#   /keys/password                 the password of the user `ana`
#   /keys/host-<a|b>-<kind>.pub    the keys of the SSH servers
#   /keys/pg/                      what the Postgres servers with TLS need
set -e
rm -rf /tmp/ready /keys/*
mkdir -p /keys/pg
cd /keys
# Nobody has to know them, so they are different after each start.
passphrase=$(openssl rand -hex 16)
password=$(openssl rand -hex 16)
printf %s "$passphrase" > passphrase
printf %s "$password" > password
: > /tmp/none
: > authorized

# Runs a command twice. It gets a file name, and then no passphrase or one.
both() {
  name=$1; shift
  "$@" "$name.plain" ""
  "$@" "$name.locked" "$passphrase"
}
openssh() { # the options of ssh-keygen, file, passphrase
  ssh-keygen -q -t "$1" -b "$2" -f "$3" -N "$4" -C test
  cat "$3.pub" >> authorized
}
pem() { # PEM or PKCS8, and the same
  ssh-keygen -q -m "$1" -t "$2" -b "$3" -f "$4" -N "$5" -C test
  cat "$4.pub" >> authorized
}
both ed25519-openssh openssh ed25519 256
both rsa-openssh openssh rsa 3072
both rsa-pkcs1 pem PEM rsa 3072
both rsa-pkcs8 pem PKCS8 rsa 3072
for bits in 256 384 521; do
  both ecdsa$bits-openssh openssh ecdsa $bits
  both ecdsa$bits-sec1 pem PEM ecdsa $bits
  both ecdsa$bits-pkcs8 pem PKCS8 ecdsa $bits
done
for kind in ed25519 ecdsa256 ecdsa384 ecdsa521 rsa; do
  for version in 2 3; do
    puttygen $kind-openssh.plain -O private --ppk-param version=$version \
      --new-passphrase /tmp/none -o $kind-ppk$version.plain
    puttygen $kind-openssh.plain -O private --ppk-param version=$version \
      --new-passphrase /keys/passphrase -o $kind-ppk$version.locked
  done
done
# ssh-keygen does not write these three.
openssl genpkey -algorithm ed25519 -out ed25519-pkcs8.plain
openssl pkcs8 -topk8 -in ed25519-pkcs8.plain -out ed25519-pkcs8.locked \
  -passout file:/keys/passphrase
openssl rsa -in rsa-pkcs1.plain -traditional -aes256 -out rsa-aes256.locked \
  -passout file:/keys/passphrase
# Text around the key, as from a file with a certificate.
openssl req -x509 -key rsa-pkcs1.plain -days 3650 -subj /CN=ana -out /tmp/ana.crt
openssl pkcs12 -export -inkey rsa-pkcs1.plain -in /tmp/ana.crt -passout file:/keys/passphrase \
  -out /tmp/ana.p12
openssl pkcs12 -in /tmp/ana.p12 -passin file:/keys/passphrase -nodes -out rsa-bag.plain
openssl pkcs12 -in /tmp/ana.p12 -passin file:/keys/passphrase \
  -passout "pass:$passphrase" -out rsa-bag.locked
# Encryption that takes more work or memory than usual.
ssh-keygen -q -t ed25519 -a 200 -f ed25519-rounds.locked -N "$passphrase" -C test
cat ed25519-rounds.locked.pub >> authorized
openssl pkcs8 -topk8 -scrypt -in ed25519-pkcs8.plain -out ed25519-scrypt.locked \
  -passout file:/keys/passphrase
openssl pkcs8 -topk8 -iter 1000000 -in ed25519-pkcs8.plain -out ed25519-iter.locked \
  -passout file:/keys/passphrase
puttygen ed25519-openssh.plain -O private --ppk-param memory=65536,passes=4 \
  --new-passphrase /keys/passphrase -o ed25519-memory.locked
openssl dsaparam -genkey -noout -out dsa.plain 2048
{
  printf 'ssh-ed25519 '
  {
    printf '\000\000\000\013ssh-ed25519\000\000\000\040'
    openssl pkey -in ed25519-pkcs8.plain -pubout -outform DER | tail -c 32
  } | base64 | tr -d '\n'
  echo
} >> authorized
chmod 644 ./*.plain ./*.locked

# A certificate for both Postgres servers. Their user has the number 70.
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj /CN=test-ca \
  -keyout /tmp/ca.key -out pg/ca.crt
openssl req -newkey rsa:2048 -nodes -subj /CN=pg -keyout pg/server.key -out /tmp/pg.csr
echo 'subjectAltName=DNS:pg15tls,DNS:pg19tls' > /tmp/names
openssl x509 -req -in /tmp/pg.csr -CA pg/ca.crt -CAkey /tmp/ca.key -CAcreateserial \
  -days 3650 -extfile /tmp/names -out pg/server.crt
chown 70:70 pg/server.key
chmod 600 pg/server.key

id ana 2> /dev/null || adduser -D ana
echo "ana:$password" | chpasswd
cat > /etc/pam.d/sshd << 'PAM'
auth required pam_unix.so
account required pam_unix.so
session required pam_permit.so
PAM
rm -f /etc/ssh/host-*
for server in a b; do
  for kind in ed25519 ecdsa rsa; do
    ssh-keygen -q -t $kind -N '' -f /etc/ssh/host-$server-$kind
    cp /etc/ssh/host-$server-$kind.pub /keys/
  done
done

serve() { # port, whose host keys, further options
  port=$1 server=$2; shift 2
  /usr/sbin/sshd.pam -D -e -f /dev/null -p $port -o PidFile=none \
    -h /etc/ssh/host-$server-ed25519 -h /etc/ssh/host-$server-ecdsa \
    -h /etc/ssh/host-$server-rsa \
    -o AuthorizedKeysFile=/keys/authorized -o StrictModes=no -o UsePAM=yes \
    -o MaxStartups=200:100:200 -o PerSourcePenalties=no "$@" &
}
# The usual server, only passwords, only questions, only keys and no way on, other host keys.
serve 22 a -o PasswordAuthentication=yes -o KbdInteractiveAuthentication=yes
serve 23 a -o PubkeyAuthentication=no -o PasswordAuthentication=yes \
  -o KbdInteractiveAuthentication=no
serve 24 a -o PubkeyAuthentication=no -o PasswordAuthentication=no \
  -o KbdInteractiveAuthentication=yes
serve 25 a -o PasswordAuthentication=no -o KbdInteractiveAuthentication=no \
  -o AllowTcpForwarding=no
serve 26 b
for port in 22 23 24 25 26; do
  until nc -z 127.0.0.1 $port; do sleep 0.1; done
done
touch /tmp/ready
wait
