#!/usr/bin/env bash
# Boot setup for one benchmark server (EC2 m7a.2xlarge, Ubuntu 24.04). `ctl aws up` sends it as user data,
# with a HOURS=<n> line put in below the first; cloud-init runs it as root.
# Writes /var/lib/fastgate-ready when done, or /var/lib/fastgate-setup-failed.
set -euxo pipefail
exec > /var/log/fastgate-setup.log 2>&1

# A hard stop: the instance shuts down, and so terminates, after HOURS hours.
shutdown -h "+$((HOURS * 60))" "fastgate benchmark time limit"

trap 'touch /var/lib/fastgate-setup-failed' ERR

export DEBIAN_FRONTEND=noninteractive
apt-get update -q
apt-get install -yq build-essential clang lld mold cmake ninja-build protobuf-compiler \
  libssl-dev pkg-config docker.io docker-compose-v2 git jq time zstd unzip curl python3-venv ccache \
  sysstat openjdk-21-jdk-headless
usermod -aG docker ubuntu

# Ubuntu's crash reporter catches every intended abort in death tests (abseil, gtest),
# which slows the tests and writes crash files into the disk-write numbers.
systemctl disable --now apport.service || true
echo 'kernel.core_pattern=|/bin/false' > /etc/sysctl.d/60-fastgate-core.conf && sysctl -p /etc/sysctl.d/60-fastgate-core.conf

# User systemd for ubuntu outlives ssh, and gets cpu, memory and io accounting,
# because fastgate and the measuring wrapper run in user scopes.
mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpu cpuset io memory pids\n' > /etc/systemd/system/user@.service.d/delegate.conf
systemctl daemon-reload
loginctl enable-linger ubuntu
# Restart the user manager so it picks up the docker group added above; one started earlier lacks it.
systemctl restart user@$(id -u ubuntu).service

sudo -u ubuntu -H bash -euxo pipefail <<'USER'
cd ~
curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
curl -sSf https://mise.run | sh
# Tools on PATH above the interactive guard, so a plain `ssh host cmd` finds them.
{
  echo 'export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"'
  echo 'eval "$($HOME/.local/bin/mise activate bash --shims)"'
  echo 'export XDG_RUNTIME_DIR=/run/user/$(id -u)'
  echo 'export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus'
  cat ~/.bashrc
} > ~/.bashrc.new && mv ~/.bashrc.new ~/.bashrc
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
mise use -g node@lts pnpm@latest bun@latest uv@latest go@latest bazelisk@latest
curl -LsSf https://get.nexte.st/latest/linux | tar zxf - -C ~/.cargo/bin
mkdir -p ~/fastgate-lab/fg-test-repo ~/fastgate-lab/bench
USER

touch /var/lib/fastgate-ready
