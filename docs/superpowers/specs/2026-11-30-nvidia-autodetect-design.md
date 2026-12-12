# NVIDIA driver autodetection

## Intent
People installing Hype Niri on their own hardware should get a working NVIDIA
driver for their GPU without choosing or troubleshooting one.

## Goals
- Detect NVIDIA GPUs and install the matching driver, with no new questions.
- A driver problem never aborts the desktop install.
- Never knowingly leave a system that boots to a black screen.

## Non-goals
- Replacing, migrating or removing a driver the user already has.
- 32-bit libraries, CUDA, PRIME offload setup, Secure Boot module signing.
- AMD or Intel driver changes. Kernel parameters or initramfs config edits.

Anti-goal: a clean-looking install that fails to show a desktop after reboot.

## Approaches
1. **PCI device ID from `/sys` (chosen).** No dependencies, works before any
   driver is installed, testable with fake files. Cutoffs need maintenance.
2. Chip name from `lspci`. Readable, but needs `pciutils` and a current
   `pci.ids`.
3. NVIDIA's supported-GPU lists. Precise, but another dataset to ship or fetch.

## Design

### Detection
Read `/sys/bus/pci/devices/*/{vendor,class,device}` under the installer's
`root` path (so tests can fake it). Keep vendor `0x10de` with class `0x03xxxx`.

| Device ID | Generation | Action |
|---|---|---|
| `>= 0x1E00` | Turing and newer | `nvidia-open-dkms`, `nvidia-utils`, `libva-nvidia-driver` |
| `0x1340..=0x1DFF` | Maxwell, Pascal, Volta | `nvidia-580xx-dkms`, `nvidia-580xx-utils` (AUR) |
| `< 0x1340` | Kepler and older | install nothing, keep `nouveau`, say why |

Cutoffs were checked by chip prefix against `pci.ids` (2026-10-04). They are
named constants with a table test using real IDs at each boundary.

### Where it runs
A new phase, "Set up NVIDIA driver", right after "Install packages", also
available as `--phase nvidia`. It runs on install and desktop update.

### Skip, change nothing, explain why
- No NVIDIA GPU (silent).
- Any NVIDIA driver already installed (anything providing `NVIDIA-MODULE`).
- GPUs that map to different actions.
- Secure Boot enabled: DKMS modules would be unsigned and fail to load while
  `nouveau` is blacklisted.
- An installed kernel (`/usr/lib/modules/*/pkgbase`) with no installable
  `<pkgbase>-headers`.

### Install and verify
1. Install `<pkgbase>-headers` for every installed kernel.
2. Install the driver packages, reusing the existing pacman/yay path.
3. Confirm with `dkms status` that the NVIDIA module is `installed` for every
   kernel.
4. On any failure in 2 or 3, remove the driver packages this run added
   (headers may stay), which removes the `nouveau` blacklist and re-runs the
   initramfs hook.
5. Report the outcome again in the final install summary. If removal fails,
   say plainly **do not reboot**, with the command to run and the log path.

`nvidia-utils` already ships the `nouveau` blacklist, so no config is written.
Existing Niri config is unchanged.

## Testing
- Unit tests with fake `/sys` and a fake `Runner`: each ID boundary, every skip
  rule, failed install, failed DKMS verification, failed rollback.
- Real hardware: only the RTX 4060 laptop is available, and it already has a
  driver, so a fresh-install run needs a clean system. The 580 path is
  untested on hardware until someone with such a card tries it. Docs say so.
- Before release, confirm the current `nvidia-open-dkms` release (620.x in the
  repos today) still supports Turing, and that 580xx supports `0x1340` upward.

## Left to the builder
Module layout, message wording, a short section in `docs/install.md`.
