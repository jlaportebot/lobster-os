# ADR 0004: The emulated machine follows the real Raspberry Pi 5

Status: accepted (2026-12-21)

## Context

The VM must run any Pi 5 image: Raspberry Pi OS, Kali, Ubuntu, LobsterOS. Those ship the stock kernel
(`kernel_2712.img`), which has 16 KiB pages, `VIRTIO_PCI` and `VIRTIO_MMIO` disabled, and the BCM2712 and RP1
drivers built in. Paravirtual shortcuts are therefore not an option: the machine must look like the board.

Today `raspi5b` places invented devices in a flat window: RP1 as a sysbus block with made-up registers, GENET
(a Raspberry Pi 4 part) and a sysbus xHCI. The Pi 5 device tree describes something else: RP1 is a PCIe endpoint
behind `brcm,bcm2712-pcie`, and Ethernet (`cdns,macb`), USB (two `snps,dwc3`), GPIO and UARTs sit inside its BAR.

## Decision

1. `bcm2712-rpi-5-b.dtb` is the specification. Every address, interrupt and compatible string comes from it.
2. Bring-up order, each proven with an unmodified stock kernel: (S1) serial console on uart10 and four cores via
   PSCI; (S2) SD card on `brcm,bcm2712-sdhci` and a root filesystem; (S3) PCIe, MIP MSI-X and RP1; (S4) Ethernet on
   the Cadence GEM; (S5) USB keyboard, pointer and storage on DWC3; (S6) a framebuffer desktop; (S7) audio, RTC,
   watchdog, thermal, fan.
3. The VM manager plays the boot firmware: it reads the FAT boot partition of the image, applies `config.txt`,
   overlays and `cmdline.txt`, and hands kernel, device tree and initramfs to the machine on every start.
4. The `lobster-*` devices stay available behind a machine property for LobsterOS until its real drivers
   replace them. Invented devices are deleted once nothing uses them.
5. LobsterOS drivers for SD, PCIe, RP1, Ethernet and USB are developed against this machine, so the same code is
   what runs on the board.

## Consequences

KVM gives near-native speed on Arm Linux hosts with a compatible CPU; Windows, macOS and x86 hosts use multi-threaded
TCG, which is slower. The emulator can show that drivers follow the device tree and that stock kernels accept the
hardware model. It cannot show electrical or timing behaviour: that needs a real Pi 5.
