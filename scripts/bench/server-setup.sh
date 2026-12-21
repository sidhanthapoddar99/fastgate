#!/usr/bin/env bash
# Boot setup for one benchmark server (EC2, Ubuntu 24.04), sent as its user data with a HOURS=<n>
# line put in below the first; cloud-init runs it as root. The server is started with the AWS CLI by
# the lead for now, and by anyrig later.
# Writes /var/lib/fastgate-ready when done, or /var/lib/fastgate-setup-failed.
set -euxo pipefail
exec > /var/log/fastgate-setup.log 2>&1

# A hard stop: the instance shuts down, and so terminates when launched with
# --instance-initiated-shutdown-behavior terminate, after HOURS hours. Without a HOURS line, 24, the most
# a server may run, so a launch that forgot the line still ends by itself.
HOURS=${HOURS:-24}
shutdown -h "+$((HOURS * 60))" "fastgate benchmark time limit"

trap 'touch /var/lib/fastgate-setup-failed' ERR

export DEBIAN_FRONTEND=noninteractive
packages=(build-essential clang lld mold cmake ninja-build protobuf-compiler
  libssl-dev pkg-config docker.io docker-compose-v2 git jq time zstd unzip curl python3-venv ccache
  sysstat openjdk-21-jdk-headless libicu74 python3-jinja2 python3-jsonschema)
# The last three: .NET needs ICU, and mbedtls's generators need Python's jinja2 and jsonschema.
install_packages() { apt-get update -q && apt-get install -yq "${packages[@]}"; }
# A mirror part way through a sync answers 404 for some minutes, so a failed fetch reads the index again
# and tries twice more. A function does not inherit the ERR trap, so the last failure marks the setup failed itself.
install_packages || { sleep 60; install_packages; } || { sleep 120; install_packages; } ||
  { touch /var/lib/fastgate-setup-failed; exit 1; }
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
  echo 'export DOTNET_ROOT="$HOME/.dotnet" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1'
  echo 'export PATH="$PATH:$HOME/.dotnet"'
  echo 'export XDG_RUNTIME_DIR=/run/user/$(id -u)'
  echo 'export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus'
  cat ~/.bashrc
} > ~/.bashrc.new && mv ~/.bashrc.new ~/.bashrc
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
mise use -g node@lts pnpm@latest bun@latest uv@latest go@latest bazelisk@latest
# One project each needs these two, so a failure is written down and does not stop the server's setup: the
# project's own adapter then refuses. Metro has a Yarn 1 lockfile. Polly's adapter installs the SDK that the
# project's global.json names, because a version named here would drift from it.
mise use -g npm:yarn@1 || echo 'MISSING: yarn, so metro cannot be set up'
if ! { curl -fsSL https://dot.net/v1/dotnet-install.sh -o ~/.local/bin/dotnet-install.sh && chmod +x ~/.local/bin/dotnet-install.sh; }; then
  rm -f ~/.local/bin/dotnet-install.sh; echo 'MISSING: dotnet-install.sh, so polly cannot be set up'
fi
curl -LsSf https://get.nexte.st/latest/linux | tar zxf - -C ~/.cargo/bin
mkdir -p ~/fastgate-lab/fg-test-repo ~/fastgate-lab/bench
USER

touch /var/lib/fastgate-ready
