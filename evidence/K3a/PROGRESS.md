# K3a Evidence & Progress Summary

- **Branch**: `feature/k3a-phys`
- **Worktree**: `/mnt/data/sd-overflow/LobsterOS/wt-k3a-phys`
- **Base / Master merged**: `4d0e056` (U1 compositor + `tools/qemu.pin` = `qemu-efe1e91`)
- **HEAD (code)**: `31ddff7` (`Merge remote-tracking branch 'origin/master' into feature/k3a-phys`)
- **Key K3a fix commits**:
  - `dc08187` — `memory: add PageDesc, IRQ-safe buddy allocator, and O(1) slab heap (K3a)`
  - `54e6c75` — `memory: use crate::arch::cpu::core_id() and format K3a modules`
  - `c6a43ff` — `memory: fix 5 clippy warnings in buddy.rs and page.rs`
  - `911feb6` — `memory: fix C-K3a blockers B1-B3, majors M1-M6, and minors m2-m3`
  - `1b22335` — `memory: lock KernelPool PT ops (M2), drop HEAP_SIZE (m1), split >40-line fns (m2)`
  - `c7b7f7d` — `memory: use SlabClass type name in release_empty_slab_page`
  - `31ddff7` — `Merge remote-tracking branch 'origin/master' into feature/k3a-phys`

## CI Gate `k3a-ci7` (GitHub ARM Runners)

- **Path**: `/mnt/data/sd-overflow/LobsterOS/campaign/gates/k3a-ci7`
- **Run**: https://github.com/jlaportebot/lobster-os/actions/runs/53240902072
- **Result**: `overall fail=0`
  - `gui-harness`: `success` (`138s`, **18/18 tests passed**)
  - `host-tests`: `success` (`60s`, **1234 passed; 0 failed** + **143 passed; 0 failed**)
  - `lint`: `success` (`29s`)
  - `kernel`: `success` (`100s`)
  - `x86-check`: `success` (`29s`)
- **Kernel image**: `gates/k3a-ci7/kernel8/kernel8.img` (`31ddff74e3f8b0d2d033621dc8d462420b17ab1f`)
- **Boot time** (`k3a-ci6/gui-harness/serial.log`): `desktop-ready t_ms=928`

## KVM Harness (`k3a-ci7`)

- **Command**: `campaign/tools/harness-kvm.sh /mnt/data/sd-overflow/LobsterOS/campaign/gates/k3a-ci7/kernel8/kernel8.img k3a-ci7`
- **Accel**: `-accel kvm`
- **Result**: `rc=0`, **18/18 tests passed** (`1m12s`)

## Multi-RAM Boot Verification (`ram-sizes.log`)

Using `qemu-efe1e91/bin/qemu-system-aarch64` + `-dtb /mnt/data/sd-overflow/pi5-emulator-repo/bcm2712-rpi-5-b.dtb` under `-accel kvm`:

| Machine | RAM Arg | Total Frames | Buddy Reported RAM | Free Frames (boot) | Reserve | `/proc/meminfo` MemTotal | `/proc/meminfo` MemFree |
|---|---|---:|---:|---:|---:|---:|---:|
| `raspi5b-2g` | `2G` | `491347` | `1919 MB` | `483893` | `4838` | `1965388 kB` | `1926256 kB` |
| `raspi5b` | `4G` | `1015635` | `3967 MB` | `1006133` | `10061` | `4062540 kB` | `4015216 kB` |
| `raspi5b-8g` | `8G` | `2064211` | `8063 MB` | `2050613` | `20506` | `8256844 kB` | `8193136 kB` |
| `raspi5b-16g` | `16G` | `4161363` | `16255 MB` | `4139573` | `41395` | `16645452 kB` | `16548976 kB` |

All 4 RAM variants booted to `lobster:/home/user#` and served `free`, `cat /proc/meminfo`, and `cat /proc/slabinfo`.

## 100× `/bin/hello` Zero-Leak Test (`leak-100.log`)

- **Machine**: `raspi5b` (`4G`, `-accel kvm`)
- **Spawns completed**: `100`
- **Refused invalid frees**: `0`
- **Free memory after 100× `/bin/hello`**: `1003804 frames (4015216 KB)` — matches 4 GiB boot `MemFree: 4015216 kB` (`0` frames leaked)

## 100k Mixed-Size Slab Benchmark (`bench-100k.txt`)

Host aarch64 O(1) `SlabPage` freelist model (8 classes `16..=2048 B`, 50,000 live objects, 100,000 mixed-size alloc/free pairs):

- `phase1_fill_50k_live_ms=193.858`
- `phase2_churn_100k_pairs_ms=310.952`
- `ns_per_pair=3109.5`
- `total_slab_pages=10232`
- `leaked_objects=0`
- `checksum=0x8019b5ec09f53`
