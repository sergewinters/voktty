#!/bin/bash
# Run from the repository root on Linux with permission to create namespaces.
set -euo pipefail
cd src-tauri
cargo build --locked --bin voktty
runner=$(cargo test --lib --locked --no-run --message-format=json | python3 -c '
import json, sys
executables = [item["executable"] for item in map(json.loads, sys.stdin)
               if item.get("executable") and item["target"]["name"] == "voktty_lib"]
assert len(executables) == 1
print(executables[0])')
desktop=$(dirname "$(dirname "$runner")")/voktty
test -x "$desktop"
exec unshare --net --mount --pid --fork bash -s -- "$runner" "$desktop" <<'ISOLATED'
set -euo pipefail
[[ $EUID == 0 && $$ == 1 && $(ip -o link show | wc -l) == 1 ]]
mount --make-rprivate /
mount -t tmpfs -o mode=1777 tmpfs /tmp
mount -t tmpfs tmpfs /run
mkdir -m 755 /run/sshd
ip link set lo up
mkdir -m 700 /tmp/fixture
chown 65534:65534 /tmp/fixture
printf 'sshfixture:*:65534:65534::/tmp/fixture:/bin/sh\n' > /run/passwd
awk -F: '$3 != 65534' /etc/passwd >> /run/passwd
mount --bind /run/passwd /etc/passwd
ssh-keygen -q -t ed25519 -N '' -f /run/host
runuser -u sshfixture -- ssh-keygen -q -t ed25519 -N fixture-only -f /tmp/fixture/client
runuser -u sshfixture -- ssh-keygen -q -t ed25519 -N relay-only -f /tmp/fixture/relay
cat /tmp/fixture/{client,relay}.pub > /tmp/fixture/authorized_keys
chown 65534:65534 /tmp/fixture/authorized_keys
printf '127.0.0.1,127.0.0.2 %s\n' "$(cat /run/host.pub)" > /run/known_hosts
cat > /run/ssh-client <<'EOF'
User sshfixture
IdentitiesOnly yes
StrictHostKeyChecking yes
UserKnownHostsFile /run/known_hosts
GlobalKnownHostsFile /dev/null
ConnectTimeout 3
Host relay
    HostName 127.0.0.1
    IdentityFile /tmp/fixture/relay
Host target
    HostName 127.0.0.2
    ProxyJump relay
Host !relay *
    IdentityFile /tmp/fixture/client
EOF
cat > /run/ssh-server <<'EOF'
ListenAddress 127.0.0.1
ListenAddress 127.0.0.2
HostKey /run/host
AllowUsers sshfixture
AuthenticationMethods publickey
AuthorizedKeysFile /tmp/fixture/authorized_keys
AllowTcpForwarding local
PermitOpen 127.0.0.2:22
AllowAgentForwarding no
X11Forwarding no
PermitTTY no
ForceCommand /bin/true
EOF
/usr/sbin/sshd -f /run/ssh-server -e
runuser -u sshfixture -- env -i PATH=/usr/bin:/bin HOME=/tmp/fixture \
  VOKTTY_FIXTURE_DESKTOP="$2" timeout 45 ssh-agent "$1" --ignored --exact \
  modules::remote::auth::tests::openssh_encrypted_identity
ISOLATED
