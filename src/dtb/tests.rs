//! Unit tests for the pure FDT parser (`src/dtb/fdt.rs`).

use super::fdt::{Fdt, FdtError, FDT_MAGIC};

const PI5_DTB: &[u8] = include_bytes!("../../tests/fixtures/fdt/pi5-16g.dtb");
const QEMU_DTB: &[u8] = include_bytes!("../../tests/fixtures/fdt/qemu-raspi5b.dtb");
const RESERVED_DTB: &[u8] = include_bytes!("../../tests/fixtures/fdt/reserved.dtb");

struct FdtBuilder {
    struct_buf: alloc::vec::Vec<u8>,
    strings_buf: alloc::vec::Vec<u8>,
}

impl FdtBuilder {
    fn new() -> Self {
        Self {
            struct_buf: alloc::vec::Vec::new(),
            strings_buf: alloc::vec::Vec::new(),
        }
    }

    fn begin_node(&mut self, name: &str) {
        self.push_u32(1);
        self.struct_buf.extend_from_slice(name.as_bytes());
        self.struct_buf.push(0);
        self.pad4();
    }

    fn end_node(&mut self) {
        self.push_u32(2);
    }

    fn prop(&mut self, name: &str, val: &[u8]) {
        let name_off = self.intern_string(name);
        self.push_u32(3);
        self.push_u32(val.len() as u32);
        self.push_u32(name_off);
        self.struct_buf.extend_from_slice(val);
        self.pad4();
    }

    fn prop_u32(&mut self, name: &str, val: u32) {
        self.prop(name, &val.to_be_bytes());
    }

    fn prop_str(&mut self, name: &str, val: &str) {
        let mut buf = alloc::vec::Vec::from(val.as_bytes());
        buf.push(0);
        self.prop(name, &buf);
    }

    fn finish(mut self) -> alloc::vec::Vec<u8> {
        self.push_u32(9);
        let header_size = 40u32;
        let off_rsvmap = header_size;
        let rsvmap_size = 16u32;
        let off_struct = off_rsvmap + rsvmap_size;
        let size_struct = self.struct_buf.len() as u32;
        let off_strings = off_struct + size_struct;
        let size_strings = self.strings_buf.len() as u32;
        let totalsize = off_strings + size_strings;

        let mut out = alloc::vec::Vec::with_capacity(totalsize as usize);
        for word in [
            FDT_MAGIC,
            totalsize,
            off_struct,
            off_strings,
            off_rsvmap,
            17,
            16,
            0,
            size_strings,
            size_struct,
        ] {
            out.extend_from_slice(&word.to_be_bytes());
        }
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&self.struct_buf);
        out.extend_from_slice(&self.strings_buf);
        out
    }

    fn push_u32(&mut self, v: u32) {
        self.struct_buf.extend_from_slice(&v.to_be_bytes());
    }

    fn pad4(&mut self) {
        while (self.struct_buf.len() & 3) != 0 {
            self.struct_buf.push(0);
        }
    }

    fn intern_string(&mut self, s: &str) -> u32 {
        let off = self.strings_buf.len() as u32;
        self.strings_buf.extend_from_slice(s.as_bytes());
        self.strings_buf.push(0);
        off
    }
}

#[test]
fn parses_checked_in_fixtures() {
    let pi5 = Fdt::parse(PI5_DTB);
    assert!(pi5.is_ok());
    let pi5 = pi5.unwrap();
    assert!(pi5.total_memory_size() > 0);

    let qemu = Fdt::parse(QEMU_DTB);
    assert!(qemu.is_ok());
    let qemu = qemu.unwrap();
    assert!(qemu.total_memory_size() > 0);

    let reserved = Fdt::parse(RESERVED_DTB);
    assert!(reserved.is_ok());
    let reserved = reserved.unwrap();
    assert!(reserved.total_memory_size() > 0);
}

#[test]
fn rejects_corrupt_and_truncated_blobs() {
    assert_eq!(Fdt::parse(&[]).err(), Some(FdtError::Truncated));
    assert_eq!(Fdt::parse(&[0u8; 39]).err(), Some(FdtError::Truncated));
    let mut bad = alloc::vec::Vec::from(QEMU_DTB);
    bad[0] ^= 0xFF;
    assert_eq!(Fdt::parse(&bad).err(), Some(FdtError::BadMagic));
    assert_eq!(Fdt::parse(&QEMU_DTB[..48]).err(), Some(FdtError::Truncated));
}

#[test]
fn multi_range_memory_and_chosen_and_cpus() {
    let mut b = FdtBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_str("model", "Test Pi 5");
    b.prop("compatible", b"raspberrypi,5-model-b\0brcm,bcm2712\0");

    b.begin_node("memory@0");
    let mut mem_reg = alloc::vec::Vec::new();
    for val in [0u64, 0x4000_0000, 0x1_0000_0000, 0x2000_0000] {
        mem_reg.extend_from_slice(&val.to_be_bytes());
    }
    b.prop("reg", &mem_reg);
    b.end_node();

    b.begin_node("chosen");
    b.prop_str("bootargs", "console=ttyAMA10,115200");
    b.prop_str("stdout-path", "serial10:115200n8");
    b.end_node();

    b.begin_node("cpus");
    b.prop_u32("#address-cells", 1);
    b.prop_u32("#size-cells", 0);
    for id in 0u32..4 {
        b.begin_node(&alloc::format!("cpu@{id}"));
        b.prop_u32("reg", id);
        b.end_node();
    }
    b.end_node();

    b.end_node();
    let blob = b.finish();
    let fdt = Fdt::parse(&blob).unwrap();

    assert_eq!(fdt.root_model(), Some("Test Pi 5"));
    assert!(fdt.root_compatible_matches("brcm,bcm2712"));
    assert!(!fdt.root_compatible_matches("brcm,bcm2711"));
    assert_eq!(fdt.cpu_count(), 4);
    assert_eq!(fdt.chosen_bootargs(), Some("console=ttyAMA10,115200"));
    assert_eq!(fdt.chosen_stdout_path(), Some("serial10:115200n8"));
    let (ranges, n) = fdt.memory_ranges();
    assert_eq!(n, 2);
    assert_eq!(ranges[0].base, 0);
    assert_eq!(ranges[0].size, 0x4000_0000);
    assert_eq!(ranges[1].base, 0x1_0000_0000);
    assert_eq!(ranges[1].size, 0x2000_0000);
    assert_eq!(fdt.total_memory_size(), 0x6000_0000);
}

#[test]
fn nested_ranges_translation_and_disabled_filter() {
    let mut b = FdtBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 1);

    b.begin_node("soc");
    b.prop_u32("#address-cells", 1);
    b.prop_u32("#size-cells", 1);
    // Map child 0x7c00_0000 -> parent 0x10_7c00_0000, len 0x0400_0000
    let mut ranges = alloc::vec::Vec::new();
    ranges.extend_from_slice(&0x7c00_0000u32.to_be_bytes());
    ranges.extend_from_slice(&0x10_7c00_0000u64.to_be_bytes());
    ranges.extend_from_slice(&0x0400_0000u32.to_be_bytes());
    b.prop("ranges", &ranges);

    b.begin_node("serial@7d001000");
    b.prop("compatible", b"arm,pl011\0arm,primecell\0");
    b.prop("status", b"disabled\0");
    b.prop("reg", &[0x7d, 0x00, 0x10, 0x00, 0x00, 0x00, 0x02, 0x00]);
    b.end_node();

    b.begin_node("serial@7d002000");
    b.prop("compatible", b"arm,pl011\0arm,primecell\0");
    b.prop("status", b"okay\0");
    b.prop("reg", &[0x7d, 0x00, 0x20, 0x00, 0x00, 0x00, 0x02, 0x00]);
    b.prop("interrupts", &[0, 0, 0, 0, 0, 0, 0, 121, 0, 0, 0, 4]);
    b.end_node();

    b.end_node();
    b.end_node();
    let blob = b.finish();
    let fdt = Fdt::parse(&blob).unwrap();

    let uart = fdt.find_compatible("arm,pl011").unwrap();
    assert_eq!(uart.name, "serial@7d002000");
    let reg = uart.first_reg().unwrap();
    assert_eq!(reg.base, 0x10_7d00_2000);
    assert_eq!(reg.size, 0x200);
    assert_eq!(uart.interrupt_cell(1), Some(121));
}

#[cfg(feature = "std")]
#[test]
fn parses_real_pi5_dtb_if_present() {
    let path = std::path::Path::new("/mnt/data/work/pi5-images/boot/bcm2712-rpi-5-b.dtb");
    if !path.exists() {
        return;
    }
    let bytes = std::fs::read(path).unwrap();
    let fdt = Fdt::parse(&bytes).unwrap();
    assert!(fdt.root_compatible_matches("brcm,bcm2712"));
    assert!(fdt.cpu_count() >= 4);
    assert!(fdt.find_compatible("arm,gic-400").is_some());
    assert!(fdt.find_compatible("arm,pl011").is_some());
    assert!(fdt
        .find_compatible("raspberrypi,bcm2835-firmware")
        .is_some());
}

#[test]
fn deeply_nested_nodes_do_not_panic() {
    let mut b = FdtBuilder::new();
    for i in 0..12 {
        b.begin_node(&alloc::format!("lvl{i}"));
        b.prop_u32("#address-cells", 1);
        b.prop_u32("#size-cells", 1);
    }
    b.prop("compatible", b"test,deep\0");
    b.prop("reg", &[0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x01, 0x00]);
    for _ in 0..12 {
        b.end_node();
    }
    let blob = b.finish();
    let fdt = Fdt::parse(&blob).unwrap();
    let node = fdt.find_compatible("test,deep").unwrap();
    let reg = node.first_reg().unwrap();
    assert_eq!(reg.base, 0x1000);
    assert_eq!(reg.size, 0x100);
}
