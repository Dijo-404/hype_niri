#!/usr/bin/env bash
# Runs the NVIDIA installer phase against real Arch packages and a real DKMS
# build in a throwaway Docker container. Nothing touches the host system.
#
# Usage: tests/nvidia-sim.sh SCENARIO
#   real-gpu                 reads this machine's real PCI devices
#   fake-turing              RTX 4060 ID: nvidia-open-dkms is installed and built
#   fake-pascal              GTX 1080 ID: nvidia-580xx-dkms is built from the AUR
#   fake-kepler              GT 710 ID: nouveau is kept, nothing installed
#   rerun-skip               second run leaves the installed driver alone
#   missing-kernel-rollback  DKMS cannot build for one kernel, so it rolls back
#   ctrl-c-rollback          Ctrl+C during the DKMS build does not stop it
#   tostop-rollback          rollback still finishes with `stty tostop` set
#   hangup-during-build      the terminal disappears mid-build (an SSH drop)
# Needs Docker and a debug build: cargo build -p hype-install
set -uo pipefail
usage() { sed -n '5,15s/^# \{0,1\}//p' "$0" >&2; exit 2; }
repo=$(cd "$(dirname "$0")/.." && pwd)
scenario=${1:-}
case $scenario in
    real-gpu | fake-turing | fake-pascal | fake-kepler | rerun-skip | missing-kernel-rollback | \
        ctrl-c-rollback | tostop-rollback | hangup-during-build) ;;
    *) usage ;;
esac
# A missing bind-mount source would make Docker create it as a root-owned directory.
bin=${CARGO_TARGET_DIR:-$repo/target}/debug/hype-install
[[ -f $bin && -x $bin ]] || { echo "build first: cargo build -p hype-install" >&2; exit 1; }
fake=$(mktemp -d)
trap 'rm -rf "$fake"' EXIT
docker build -q -t hype-nvidia-sim - >/dev/null <<'DOCKERFILE' || exit 1
FROM archlinux:latest
RUN pacman -Syu --noconfirm --needed base-devel sudo git linux mkinitcpio && pacman -Scc --noconfirm
RUN useradd -m tester && echo 'tester ALL=(ALL) NOPASSWD: ALL' > /etc/sudoers.d/tester
USER tester
WORKDIR /home/tester
DOCKERFILE
args=(--rm -t -v "$repo:/src:ro" -v "$(realpath "$bin"):/usr/local/bin/hype-install:ro")

gpu() { # fake PCI device: slot vendor class device
    mkdir -p "$fake/$1"
    printf '%s\n' "$2" > "$fake/$1/vendor"; printf '%s\n' "$3" > "$fake/$1/class"; printf '%s\n' "$4" > "$fake/$1/device"
}
case $scenario in
    real-gpu) ;;
    fake-pascal) gpu 0000:01:00.0 0x10de 0x030000 0x1b80 ;;
    fake-kepler) gpu 0000:01:00.0 0x10de 0x030000 0x128b ;;
    *) gpu 0000:01:00.0 0x10de 0x030000 0x28e0; gpu 0000:01:00.1 0x10de 0x040300 0x22be ;;
esac
[[ $scenario == real-gpu ]] || args+=(-v "$fake:/sys/bus/pci/devices:ro")

phase='hype-install --source /src --phase nvidia; code=$?; echo "phase exit=$code"'
report='echo "--- packages:"; pacman -Qq | grep -E "^(nvidia|libva-nvidia|linux|dkms)" ; echo "--- dkms:"; dkms status 2>&1; echo "--- initramfs:"; ls -l /boot 2>&1 | tail -n +2'
case $scenario in
    fake-pascal) setup='git clone -q --depth 1 https://aur.archlinux.org/yay-bin.git /tmp/yay && (cd /tmp/yay && makepkg -si --noconfirm >/dev/null 2>&1) && echo yay ready;' ;;
    rerun-skip) setup="$phase; echo '=== second run';" ;;
    # A kernel directory that claims to be "linux" but DKMS cannot build for.
    tostop-rollback) setup='stty tostop; sudo mkdir -p /usr/lib/modules/9.9.9-arch1-1 && echo linux | sudo tee /usr/lib/modules/9.9.9-arch1-1/pkgbase >/dev/null;' ;;
    missing-kernel-rollback) setup='sudo mkdir -p /usr/lib/modules/9.9.9-arch1-1 && echo linux | sudo tee /usr/lib/modules/9.9.9-arch1-1/pkgbase >/dev/null;' ;;
    *) setup='' ;;
esac
if [[ $scenario == ctrl-c-rollback ]]; then
    # Press Ctrl+C (SIGINT to the foreground process group) once the DKMS build starts.
    # Job control gives the installer its own process group while keeping the terminal,
    # like a foreground job; pkill -g then does what Ctrl+C does to that group.
    cmd="set -m; { $phase; exit \$code; } & job=\$!; until pgrep -x cc1 >/dev/null || ! kill -0 \$job 2>/dev/null; do sleep 1; done; sleep 3; echo '>>> Ctrl+C sent'; sudo pkill -INT -g \$job; sleep 2; echo '>>> Ctrl+C sent again'; sudo pkill -INT -g \$job; wait \$job; code=\$?; $report; exit \$code"
elif [[ $scenario == hangup-during-build ]]; then
    # script(1) owns the installer's terminal; killing it closes that terminal.
    cmd="script -qfc 'hype-install --source /src --phase nvidia' /tmp/term.log & term=\$!; until pgrep -x cc1 >/dev/null || ! kill -0 \$term 2>/dev/null; do sleep 1; done; sleep 3; echo '>>> terminal closed'; kill -9 \$term; sleep 1; while pgrep -x hype-install >/dev/null; do sleep 2; done; echo '>>> installer exited'; $report"
else
    cmd="$setup $phase; $report; exit \$code"
fi
# The packages phase syncs before NVIDIA runs; a cached image may be days old.
docker run "${args[@]}" hype-nvidia-sim bash -c "sudo pacman -Syu --noconfirm >/dev/null 2>&1; $cmd"
