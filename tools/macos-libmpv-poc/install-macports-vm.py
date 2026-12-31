"""Install the approved MacPorts package and NASM on the Intel build VM."""
import pathlib
import shlex
import subprocess
import sys

remote = """set -e
cd "$HOME/mpv-152/macports-setup"
shasum -a 256 -c SHA256SUMS
pkgutil --check-signature MacPorts-2.12.7-15-Sequoia.pkg
stty -echo
printf 'VM_SUDO_READY\\n'
/usr/bin/sudo -S -p '' -v </dev/tty
/usr/bin/sudo -n /usr/bin/true
/usr/bin/sudo /usr/sbin/installer -pkg MacPorts-2.12.7-15-Sequoia.pkg -target / 2>&1 | tee install.log
/usr/bin/sudo /opt/local/bin/port install nasm 2>&1 | tee nasm-install.log
{
  /opt/local/bin/port version
  /opt/local/bin/port -q installed nasm
  /opt/local/bin/port info nasm
  /opt/local/bin/nasm -v
  shasum -a 256 /opt/local/bin/nasm
  file /opt/local/bin/nasm
  otool -l /opt/local/bin/nasm | grep -A4 LC_BUILD_VERSION
} | tee verification.log
/opt/local/bin/port cat nasm > nasm.Portfile
"""

with subprocess.Popen(
    ["ssh", "-tt", "rusttube-vm", "bash -o pipefail -c " + shlex.quote(remote)],
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.STDOUT,
) as ssh:
    for line in ssh.stdout:
        if line.strip() == b"VM_SUDO_READY":
            secret = pathlib.Path(sys.argv[1]).read_bytes().rstrip(b"\r\n")
            ssh.stdin.write(secret + b"\n")
            ssh.stdin.flush()
            del secret
        else:
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()
    sys.exit(ssh.wait())
