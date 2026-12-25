//! Shell commands: net.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["ifconfig"],
        run: bi_ifconfig,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["ping"],
        run: bi_ping,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["arp"],
        run: bi_arp,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["dhcp"],
        run: bi_dhcp,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["dhcp"],
        run: bi_dhcp_2,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["dns"],
        run: bi_dns,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["dns"],
        run: bi_dns_2,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["net"],
        run: bi_net,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["net"],
        run: bi_net_2,
        io: Io::Console,
    },
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["wifi"],
        run: bi_wifi,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["wifi"],
        run: bi_wifi_2,
        io: Io::Console,
    },
    Builtin {
        names: &["gh"],
        run: bi_gh,
        io: Io::Console,
    },
    Builtin {
        names: &["curl"],
        run: bi_curl,
        io: Io::Console,
    },
    Builtin {
        names: &["wget"],
        run: bi_wget,
        io: Io::Console,
    },
    Builtin {
        names: &["ip"],
        run: bi_ip,
        io: Io::Console,
    },
    #[cfg(feature = "qemu")]
    Builtin {
        names: &["ifconfig"],
        run: bi_ifconfig_2,
        io: Io::Console,
    },
    #[cfg(feature = "qemu")]
    Builtin {
        names: &["ping"],
        run: bi_ping_2,
        io: Io::Console,
    },
    Builtin {
        names: &["host"],
        run: bi_host,
        io: Io::Console,
    },
    Builtin {
        names: &["netstat"],
        run: bi_netstat,
        io: Io::Console,
    },
    Builtin {
        names: &["ipconfig"],
        run: bi_ipconfig,
        io: Io::Console,
    },
];

/// Parse an IPv4 address string (e.g. "192.168.1.1")
#[cfg(not(feature = "qemu_raspi5b"))]
pub(in crate::shell) fn parse_ip_addr(s: &str) -> Option<[u8; 4]> {
    let mut octets = [0u8; 4];
    let mut idx = 0;
    for part in s.split('.') {
        if idx >= 4 {
            return None;
        }
        let mut val: u8 = 0;
        let mut any = false;
        for c in part.chars() {
            match c {
                '0'..='9' => {
                    val = val.checked_mul(10)?.checked_add(c as u8 - b'0')?;
                    any = true;
                }
                _ => return None,
            }
        }
        if !any {
            return None;
        }
        octets[idx] = val;
        idx += 1;
    }
    if idx == 4 {
        Some(octets)
    } else {
        None
    }
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_ifconfig_legacy(out: &ShellOut) {
    let cfg = crate::net::config();
    out.puts("eth0: LobsterOS Network Interface\r\n");
    out.puts(&alloc::format!(
        "  MAC:   {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\r\n",
        cfg.mac_addr[0],
        cfg.mac_addr[1],
        cfg.mac_addr[2],
        cfg.mac_addr[3],
        cfg.mac_addr[4],
        cfg.mac_addr[5]
    ));
    out.puts(&alloc::format!(
        "  IP:    {}.{}.{}.{}\r\n",
        cfg.ip_addr[0],
        cfg.ip_addr[1],
        cfg.ip_addr[2],
        cfg.ip_addr[3]
    ));
    out.puts(&alloc::format!(
        "  Mask:  {}.{}.{}.{}\r\n",
        cfg.netmask[0],
        cfg.netmask[1],
        cfg.netmask[2],
        cfg.netmask[3]
    ));
    out.puts(&alloc::format!(
        "  GW:    {}.{}.{}.{}\r\n",
        cfg.gateway[0],
        cfg.gateway[1],
        cfg.gateway[2],
        cfg.gateway[3]
    ));
    out.puts(&alloc::format!(
        "  DNS:   {}.{}.{}.{}\r\n",
        cfg.dns_server[0],
        cfg.dns_server[1],
        cfg.dns_server[2],
        cfg.dns_server[3]
    ));
    out.puts(&alloc::format!(
        "  DHCP:  {}\r\n",
        if cfg.dhcp_enabled {
            "enabled"
        } else {
            "disabled"
        }
    ));
}

#[cfg(target_arch = "x86_64")]
pub(in crate::shell) fn cmd_ifconfig() {
    crate::println!("Network interfaces not available on x86_64");
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_ping_legacy(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: ping <ip>\r\n");
        return;
    }
    let dst = match parse_ip_addr(args[1]) {
        Some(ip) => ip,
        None => {
            out.puts("Invalid IP address (use x.x.x.x format)\r\n");
            return;
        }
    };
    out.puts(&alloc::format!(
        "PING {}.{}.{}.{}: sending ICMP echo request...\r\n",
        dst[0],
        dst[1],
        dst[2],
        dst[3]
    ));
    #[cfg(target_arch = "aarch64")]
    crate::net::icmp::send_echo_request(dst, 1);
    // Poll for replies for a few iterations
    for _ in 0..100 {
        #[cfg(target_arch = "aarch64")]
        crate::net::poll();
    }
    out.puts("PING done.\r\n");
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_arp(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: arp <ip> | arp dump\r\n");
        return;
    }
    if args[1] == "dump" {
        out.puts("ARP cache:\r\n");
        crate::net::arp::dump_cache();
        return;
    }
    let ip = match parse_ip_addr(args[1]) {
        Some(addr) => addr,
        None => {
            out.puts("Invalid IP address\r\n");
            return;
        }
    };
    out.puts(&alloc::format!(
        "Resolving {}.{}.{}.{} via ARP...\r\n",
        ip[0],
        ip[1],
        ip[2],
        ip[3]
    ));
    #[cfg(target_arch = "aarch64")]
    match crate::net::arp::resolve(ip) {
        Some(mac) => out.puts(&alloc::format!(
            "  -> {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\r\n",
            mac[0],
            mac[1],
            mac[2],
            mac[3],
            mac[4],
            mac[5]
        )),
        None => out.puts("  -> not in cache (request sent)\r\n"),
    }
    #[cfg(target_arch = "x86_64")]
    out.puts("  -> ARP not available on x86_64\r\n");
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_dhcp(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 || args[1] == "status" {
        let cfg = crate::net::config();
        out.puts(&alloc::format!(
            "DHCP status: {}\r\n",
            if cfg.dhcp_enabled {
                "enabled"
            } else {
                "disabled"
            }
        ));
        out.puts(&alloc::format!(
            "  IP: {}.{}.{}.{}\r\n",
            cfg.ip_addr[0],
            cfg.ip_addr[1],
            cfg.ip_addr[2],
            cfg.ip_addr[3]
        ));
        return;
    }
    #[cfg(target_arch = "aarch64")]
    match args[1] {
        "renew" => {
            out.puts("DHCP: sending discover...\r\n");
            if crate::net::dhcp::discover() {
                let cfg = crate::net::config();
                out.puts(&alloc::format!(
                    "DHCP: leased {}.{}.{}.{}\r\n",
                    cfg.ip_addr[0],
                    cfg.ip_addr[1],
                    cfg.ip_addr[2],
                    cfg.ip_addr[3]
                ));
            } else {
                out.puts("DHCP: no response\r\n");
            }
        }
        "release" => {
            crate::net::set_ip_addr([0, 0, 0, 0]);
            crate::net::set_gateway([0, 0, 0, 0]);
            out.puts("DHCP: lease released\r\n");
        }
        _ => out.puts("Usage: dhcp [renew|release|status]\r\n"),
    }
    #[cfg(target_arch = "x86_64")]
    {
        Uart10::puts("DHCP not available on x86_64\r\n");
    }
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_net(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: net <poll|stats>\r\n");
        return;
    }
    match args[1] {
        "poll" => {
            out.puts("Polling network (1 packet)...\r\n");
            crate::net::poll();
            out.puts("Done.\r\n");
        }
        "stats" => {
            let cfg = crate::net::config();
            out.puts("Network stats:\r\n");
            out.puts(&alloc::format!(
                " MAC: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}\r\n",
                cfg.mac_addr[0],
                cfg.mac_addr[1],
                cfg.mac_addr[2],
                cfg.mac_addr[3],
                cfg.mac_addr[4],
                cfg.mac_addr[5]
            ));
            out.puts(&alloc::format!(
                " IP: {}.{}.{}.{}\r\n",
                cfg.ip_addr[0],
                cfg.ip_addr[1],
                cfg.ip_addr[2],
                cfg.ip_addr[3]
            ));
            crate::net::arp::dump_cache();
        }
        _ => out.puts("Usage: net <poll|stats>\r\n"),
    }
}

#[cfg(not(feature = "qemu_raspi5b"))]
pub(in crate::shell) fn cmd_dns(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: dns <domain>\r\n");
        out.puts("Example: dns example.com\r\n");
        return;
    }
    let domain = args[1];
    out.puts(&alloc::format!("Resolving {} via DNS...\r\n", domain));
    #[cfg(target_arch = "aarch64")]
    match crate::net::dns::resolve(domain) {
        Some(ip) => out.puts(&alloc::format!(
            "{} -> {}.{}.{}.{}\r\n",
            domain,
            ip[0],
            ip[1],
            ip[2],
            ip[3]
        )),
        None => out.puts(&alloc::format!("Failed to resolve {}\r\n", domain)),
    }
    #[cfg(target_arch = "x86_64")]
    out.puts("DNS not available on x86_64\r\n");
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
pub(in crate::shell) fn cmd_wifi(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: wifi <scan|connect|save|disconnect|status|bg_scan|roam_threshold|power_save|rssi>\r\n");
        out.puts("  wifi scan                    - Scan for available networks\r\n");
        out.puts("  wifi connect <ssid> [pass]   - Connect to network (WPA2/WPA3)\r\n");
        out.puts("  wifi save <ssid> [pass]      - Save network for auto-connect\r\n");
        out.puts("  wifi disconnect              - Disconnect from current network\r\n");
        out.puts("  wifi status                  - Show connection status\r\n");
        out.puts("  wifi bg_scan <on|off> [ms]   - Enable/disable background scan\r\n");
        out.puts("  wifi roam_threshold <db>     - Set roam threshold in dB\r\n");
        out.puts("  wifi power_save <on|off>     - Enable/disable WMM power save\r\n");
        out.puts("  wifi rssi                    - Show current AP RSSI\r\n");
        return;
    }
    match args[1] {
        "scan" => {
            out.puts("Scanning for WiFi networks...\r\n");
            match crate::drivers::wifi::scan() {
                Ok(results) => {
                    if results.is_empty() {
                        out.puts("No networks found.\r\n");
                    } else {
                        out.puts(&alloc::format!("Found {} network(s):\r\n", results.len()));
                        for (i, bss) in results.iter().enumerate() {
                            let ssid = core::str::from_utf8(&bss.ssid[..bss.ssid_len as usize])
                                .unwrap_or("<invalid>");
                            let security_str = match bss.security {
                                crate::drivers::wifi::SecurityType::Open => "OPEN",
                                crate::drivers::wifi::SecurityType::Wep => "WEP",
                                crate::drivers::wifi::SecurityType::WpaPsk => "WPA-PSK",
                                crate::drivers::wifi::SecurityType::Wpa2Psk => "WPA2-PSK",
                                crate::drivers::wifi::SecurityType::Wpa3Sae => "WPA3-SAE",
                                _ => "UNKNOWN",
                            };
                            out.puts(&alloc::format!(
                                "  {}  {}  Ch:{}  RSSI:{}  {}\r\n",
                                i,
                                ssid,
                                bss.channel,
                                bss.rssi,
                                security_str
                            ));
                        }
                    }
                }
                Err(e) => {
                    crate::println!("Scan failed: {:?}", e);
                }
            }
        },
        "connect" => {
            if argc < 3 {
                Uart10::puts("Usage: wifi connect <ssid> [password]\r\n");
                return;
            }
            let ssid = args[2].as_bytes();
            let password = if argc >= 4 { args[3].as_bytes() } else { &[] };
            crate::println!("Connecting to {}...", args[2]);
            match crate::drivers::wifi::connect(ssid, password) {
                Ok(()) => {
                    crate::println!("Connected successfully!");
                    // Wait for 4-way handshake to complete (link_up = true)
                    Uart10::puts("Waiting for handshake...\r\n");
                    let mut handshake_timeout = 5_000_000u64; // ~50 seconds
                    while !crate::drivers::wifi::link_up() {
                        if handshake_timeout == 0 {
                            Uart10::puts("Handshake timeout\r\n");
                            break;
                        }
                        handshake_timeout -= 1;
                        crate::arch::cpu::delay_us(10);
                        crate::drivers::wifi::poll();
                    }
                    if crate::drivers::wifi::link_up() {
                        crate::println!("Handshake complete, link up!");
                    }
                    // Run DHCP to get IP address
                    Uart10::puts("Requesting DHCP lease...\r\n");
                    if crate::net::dhcp::discover() {
                        let cfg = crate::net::config();
                        crate::println!(
                            "DHCP leased: {}.{}.{}.{}",
                            cfg.ip_addr[0],
                            cfg.ip_addr[1],
                            cfg.ip_addr[2],
                            cfg.ip_addr[3]
                        );
                    } else {
                        Uart10::puts("DHCP failed (no response)\r\n");
                    }
                }
                Err(e) => {
                    crate::println!("Connection failed: {:?}", e);
                }
            }
            // Save network for auto-connect on boot
            if let Err(e) = crate::drivers::wifi::save_network(ssid, password) {
                crate::println!("Warning: failed to save network: {:?}", e);
            }
        },
        "save" => {
            if argc < 3 {
                Uart10::puts("Usage: wifi save <ssid> [password]\r\n");
                return;
            }
            let ssid = args[2].as_bytes();
            let password = if argc >= 4 { args[3].as_bytes() } else { &[] };
            match crate::drivers::wifi::save_network(ssid, password) {
                Ok(()) => crate::println!("Network saved for auto-connect"),
                Err(e) => crate::println!("Save failed: {:?}", e),
            }
        },
        "disconnect" => match crate::drivers::wifi::disconnect() {
            Ok(()) => crate::println!("Disconnected."),
            Err(e) => crate::println!("Disconnect failed: {:?}", e),
        },
        "status" => {
            if crate::drivers::wifi::link_up() {
                let (ssid_bytes, len) = crate::drivers::wifi::connected_ssid();
                let ssid = core::str::from_utf8(&ssid_bytes[..len]).unwrap_or("<invalid>");
                let bssid = crate::drivers::wifi::connected_bssid();
                crate::println!("Connected to: {}", ssid);
                crate::println!(
                    "BSSID: {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    bssid[0],
                    bssid[1],
                    bssid[2],
                    bssid[3],
                    bssid[4],
                    bssid[5]
                );
                let cfg = crate::net::config();
                crate::println!(
                    "IP: {}.{}.{}.{}",
                    cfg.ip_addr[0],
                    cfg.ip_addr[1],
                    cfg.ip_addr[2],
                    cfg.ip_addr[3]
                );
            } else {
                Uart10::puts("Not connected to any network.\r\n");
            }
        },
        "bg_scan" => {
            if argc < 3 {
                Uart10::puts("Usage: wifi bg_scan <on|off> [interval_ms]\r\n");
                return;
            }
            let enabled = match args[2] {
                "on" | "enable" | "true" | "1" => true,
                "off" | "disable" | "false" | "0" => false,
                _ => {
                    Uart10::puts("Invalid value. Use 'on' or 'off'.\r\n");
                    return;
                }
            };
            crate::drivers::wifi::wifi_enable_background_scan(enabled);
            if enabled && argc >= 4 {
                if let Ok(interval) = args[3].parse::<u32>() {
                    crate::drivers::wifi::wifi_set_bg_scan_interval(interval);
                }
            }
        },
        "roam_threshold" => {
            if argc < 3 {
                Uart10::puts("Usage: wifi roam_threshold <db>\r\n");
                return;
            }
            if let Ok(threshold) = args[2].parse::<i8>() {
                crate::drivers::wifi::wifi_set_roam_threshold(threshold);
            } else {
                Uart10::puts("Invalid threshold value.\r\n");
            }
        },
        "power_save" => {
            if argc < 3 {
                Uart10::puts("Usage: wifi power_save <on|off>\r\n");
                return;
            }
            let enabled = match args[2] {
                "on" | "enable" | "true" | "1" => true,
                "off" | "disable" | "false" | "0" => false,
                _ => {
                    Uart10::puts("Invalid value. Use 'on' or 'off'.\r\n");
                    return;
                }
            };
            match crate::drivers::wifi::wifi_set_power_save(enabled) {
                Ok(()) => crate::println!("Power save {}", if enabled { "enabled" } else { "disabled" }),
                Err(e) => crate::println!("Failed to set power save: {:?}", e),
            }
        },
        "rssi" => {
            let rssi = crate::drivers::wifi::wifi_current_ap_rssi();
            crate::println!("Current AP RSSI: {} dBm", rssi);
        },
        _ => Uart10::puts("Usage: wifi <scan|connect|save|disconnect|status|bg_scan|roam_threshold|power_save|rssi>\r\n"),
    }
}

/// Check if networking is available on this platform
pub(in crate::shell) fn net_available() -> bool {
    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::drivers::lobster_net::is_available()
    }
    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        true
    }
}

/// Print network-not-available message
pub(in crate::shell) fn net_unavailable_msg(cmd: &str) {
    crate::println!("{}: networking is not available in QEMU mode.", cmd);
    crate::println!(
        "{}: The QEMU raspi5b machine does not emulate the BCM2712 GENET Ethernet controller.",
        cmd
    );
    crate::println!(
        "  Network commands (curl, wget, ping, host) work on real Raspberry Pi 5 hardware."
    );
    crate::println!("  The full TCP/IP + DNS + HTTP stack is compiled in and ready.");
}

/// curl - transfer data from or to a server using HTTP
pub(in crate::shell) fn cmd_curl(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: curl [options] <url>\r\n");
        Uart10::puts("  -o <file>   Write output to file instead of stdout\r\n");
        Uart10::puts("  -s          Silent mode (suppress progress)\r\n");
        Uart10::puts("  -I          Fetch headers only (HEAD-ish)\r\n");
        Uart10::puts("\r\nExample: curl http://example.com/page\r\n");
        return 1;
    }

    if !net_available() {
        net_unavailable_msg("curl");
        return 1;
    }

    // Parse common args
    let mut output_file: Option<&str> = None;
    let mut silent = false;
    let mut url: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        match args[i] {
            "-o" | "--output" => {
                if i + 1 < argc {
                    output_file = Some(args[i + 1]);
                    i += 1;
                }
            }
            "-s" | "--silent" => {
                silent = true;
            }
            "-I" | "--head" => {
                // For now just do GET and show headers
            }
            "-h" | "--help" => {
                Uart10::puts("Usage: curl [options] <url>\r\n");
                return 0;
            }
            _ => {
                if url.is_none() && !args[i].starts_with('-') {
                    url = Some(args[i]);
                }
            }
        }
        i += 1;
    }

    let url = match url {
        Some(u) => u,
        None => {
            crate::println!("curl: no URL specified");
            return 1;
        }
    };

    if !silent {
        crate::println!("curl: connecting to {}", url);
    }

    // Fetch via appropriate backend
    #[cfg(not(feature = "qemu_raspi5b"))]
    let body_opt = crate::net::http::http_get(url).map(|resp| {
        if !silent {
            crate::println!("curl: HTTP {} ({} bytes)", resp.status_code, resp.body_len);
        }
        (
            resp.status_code,
            alloc::vec::Vec::from(&resp.body[..resp.body_len]),
        )
    });

    #[cfg(feature = "qemu_raspi5b")]
    let body_opt = crate::drivers::lobster_net::http_fetch(url).map(|body| {
        let len = body.len();
        if !silent {
            crate::println!("curl: HTTP 200 ({} bytes)", len);
        }
        (200, body)
    });

    match body_opt {
        Some((_status_code, body)) => {
            if let Some(filename) = output_file {
                // Write body to file
                use crate::fs::vfs;
                let fd = match vfs::open(filename, vfs::O_WRONLY | vfs::O_CREAT | vfs::O_TRUNC) {
                    Ok(fd) => fd,
                    Err(e) => {
                        crate::println!("curl: cannot open {} for writing: {:?}", filename, e);
                        return 1;
                    }
                };
                let _ = vfs::write(fd, &body);
                let _ = vfs::close(fd);
                if !silent {
                    crate::println!("curl: saved {} bytes to {}", body.len(), filename);
                }
            } else {
                // Print body to stdout
                let body_str = core::str::from_utf8(&body).unwrap_or("<binary data>");
                crate::println!("{}", body_str);
            }
            0
        }
        None => {
            crate::println!("curl: failed to connect or no response");
            1
        }
    }
}

/// wget - download files from the web
pub(in crate::shell) fn cmd_wget(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: wget [options] <url>\r\n");
        Uart10::puts("  -O <file>   Write to specified filename\r\n");
        Uart10::puts("  -q          Quiet mode\r\n");
        Uart10::puts("\r\nExample: wget http://example.com/file.txt\r\n");
        return 1;
    }

    if !net_available() {
        net_unavailable_msg("wget");
        return 1;
    }

    // Parse common args
    let mut output_file: Option<&str> = None;
    let mut quiet = false;
    let mut url: Option<&str> = None;

    let mut i = 1;
    while i < argc {
        match args[i] {
            "-O" | "--output-document" => {
                if i + 1 < argc {
                    output_file = Some(args[i + 1]);
                    i += 1;
                }
            }
            "-q" | "--quiet" => {
                quiet = true;
            }
            _ => {
                if url.is_none() && !args[i].starts_with('-') {
                    url = Some(args[i]);
                }
            }
        }
        i += 1;
    }

    let url = match url {
        Some(u) => u,
        None => {
            crate::println!("wget: no URL specified");
            return 1;
        }
    };

    // Determine output filename from URL if not specified
    let filename = if let Some(f) = output_file {
        f
    } else {
        // Extract filename from URL
        if let Some(idx) = url.rfind('/') {
            &url[idx + 1..]
        } else {
            "index.html"
        }
    };

    if !quiet {
        crate::println!("wget: downloading {}", url);
        crate::println!("wget: saving to {}", filename);
    }

    // Fetch via appropriate backend
    #[cfg(not(feature = "qemu_raspi5b"))]
    let body_opt = crate::net::http::http_get(url).map(|resp| {
        (
            resp.status_code,
            alloc::vec::Vec::from(&resp.body[..resp.body_len]),
        )
    });

    #[cfg(feature = "qemu_raspi5b")]
    let body_opt = crate::drivers::lobster_net::http_fetch(url).map(|body| (200, body));

    match body_opt {
        Some((status_code, body)) => {
            if status_code != 200 {
                crate::println!("wget: server returned HTTP {}", status_code);
                return 1;
            }

            use crate::fs::vfs;
            let fd = match vfs::open(filename, vfs::O_WRONLY | vfs::O_CREAT | vfs::O_TRUNC) {
                Ok(fd) => fd,
                Err(e) => {
                    crate::println!("wget: cannot create {}: {:?}", filename, e);
                    return 1;
                }
            };
            let _ = vfs::write(fd, &body);
            let _ = vfs::close(fd);

            if !quiet {
                crate::println!("wget: saved {} bytes to {}", body.len(), filename);
            }
            0
        }
        None => {
            crate::println!("wget: download failed");
            1
        }
    }
}

/// ip - show/manipulate routing, devices, policy routing and tunnels
pub(in crate::shell) fn cmd_ip(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        // Default: show interfaces
        return cmd_ifconfig(args, argc);
    }

    match args[1] {
        "addr" | "a" | "address" => cmd_ifconfig(args, argc),
        "link" | "l" => {
            if !net_available() {
                net_unavailable_msg("ip link");
                return 1;
            }
            #[cfg(not(feature = "qemu_raspi5b"))]
            {
                let mac = crate::net::genet::mac_addr();
                crate::println!(
                    "eth0: <BROADCAST,MULTICAST,UP> mtu 1500 qdisc pfifo_fast state UP",
                );
                crate::println!(
                    "    link/ether {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    mac[0],
                    mac[1],
                    mac[2],
                    mac[3],
                    mac[4],
                    mac[5]
                );
            }
            0
        }
        "route" | "r" => {
            if !net_available() {
                net_unavailable_msg("ip route");
                return 1;
            }
            #[cfg(not(feature = "qemu_raspi5b"))]
            {
                crate::println!("default via {} dev eth0", "?.?.?.?"); // gateway
                crate::println!(
                    "{} dev eth0 proto kernel scope link src ?.?.?.?",
                    "?.?.?.?/24"
                );
            }
            0
        }
        "-h" | "--help" | "help" => {
            Uart10::puts("Usage: ip <command> [options]\r\n");
            Uart10::puts("  ip addr       Show addresses\r\n");
            Uart10::puts("  ip link       Show link info\r\n");
            Uart10::puts("  ip route      Show routing table\r\n");
            0
        }
        _ => {
            crate::println!("ip: unknown subcommand '{}'", args[1]);
            1
        }
    }
}

/// ifconfig - configure network interface
pub(in crate::shell) fn cmd_ifconfig(_args: &[&str], argc: usize) -> i32 {
    let _ = argc;

    if !net_available() {
        net_unavailable_msg("ifconfig");
        crate::println!();
        crate::println!("In QEMU mode, the network stack is compiled but inactive.");
        crate::println!("Available net modules: genet, tcp, udp, dns, dhcp, http, icmp, arp");
        crate::println!();
        crate::println!("To test networking, run on real Raspberry Pi 5 hardware.");
        return 0;
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        let mac = crate::net::genet::mac_addr();

        crate::println!("eth0: flags=4163<UP,BROADCAST,RUNNING,MULTICAST>  mtu 1500");
        crate::println!(
            "        inet {}.{}.{}.{}  netmask 255.255.255.0",
            0,
            0,
            0,
            0
        ); // would show real IP
        crate::println!(
            "        ether {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            mac[0],
            mac[1],
            mac[2],
            mac[3],
            mac[4],
            mac[5]
        );
        crate::println!("        RX packets:0  TX packets:0");
        crate::println!("        RX bytes:0  TX bytes:0");
        crate::println!();
        crate::println!("lo: flags=73<UP,LOOPBACK,RUNNING>  mtu 65536");
        crate::println!("        inet 127.0.0.1  netmask 255.0.0.0");
        crate::println!("        loop  (Local loopback)");
    }
    0
}

#[cfg(feature = "qemu_raspi5b")]
/// ping - send ICMP echo requests
pub(in crate::shell) fn cmd_ping(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: ping [-c count] <host>\r\n");
        Uart10::puts("  -c <n>   Stop after n echoes (default 4)\r\n");
        return 1;
    }

    if !net_available() {
        net_unavailable_msg("ping");
        return 1;
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        let mut count: u32 = 4;
        let mut host: Option<&str> = None;

        let mut i = 1;
        while i < argc {
            match args[i] {
                "-c" => {
                    if i + 1 < argc {
                        if let Some(n) = parse_usize(args[i + 1]) {
                            count = n as u32;
                        }
                        i += 1;
                    }
                }
                _ => {
                    if host.is_none() && !args[i].starts_with('-') {
                        host = Some(args[i]);
                    }
                }
            }
            i += 1;
        }

        let host = match host {
            Some(h) => h,
            None => {
                crate::println!("ping: no host specified");
                return 1;
            }
        };

        crate::println!("PING {} ...", host);

        match crate::net::dns::resolve(host) {
            Some(ip) => {
                crate::println!(
                    "resolved {} to {}.{}.{}.{}",
                    host,
                    ip[0],
                    ip[1],
                    ip[2],
                    ip[3]
                );

                for seq in 0..count {
                    crate::net::icmp::send_echo_request(ip, seq as u16);
                    crate::println!(
                        "icmp_seq={} sent to {}.{}.{}.{}",
                        seq,
                        ip[0],
                        ip[1],
                        ip[2],
                        ip[3]
                    );
                    for _ in 0..1_000_000 {
                        crate::arch::cpu::wfe();
                    }
                }
                crate::println!("--- {} ping statistics ---", host);
                crate::println!("{} packets transmitted", count);
                0
            }
            None => {
                crate::println!("ping: cannot resolve {}", host);
                1
            }
        }
    }
    #[cfg(feature = "qemu_raspi5b")]
    {
        // In QEMU mode, use lobster-net HTTP fetch as a connectivity check
        if argc < 2 {
            Uart10::puts("Usage: ping [-c count] <host>\r\n");
            return 1;
        }

        let mut host: Option<&str> = None;
        let mut count: u32 = 4;
        let mut i = 1;
        while i < argc {
            match args[i] {
                "-c" => {
                    if i + 1 < argc {
                        if let Some(n) = parse_usize(args[i + 1]) {
                            count = n as u32;
                        }
                        i += 1;
                    }
                }
                _ => {
                    if host.is_none() && !args[i].starts_with('-') {
                        host = Some(args[i]);
                    }
                }
            }
            i += 1;
        }

        let host = match host {
            Some(h) => h,
            None => {
                crate::println!("ping: no host specified");
                return 1;
            }
        };

        let url = if host.starts_with("http://") || host.starts_with("https://") {
            alloc::string::String::from(host)
        } else {
            alloc::format!("http://{}/", host)
        };

        crate::println!("PING {} (via lobster-net HTTP fetch)", host);

        let mut transmitted = 0u32;
        let mut received = 0u32;

        for seq in 0..count {
            transmitted += 1;
            match crate::net::fetch_url(&url) {
                Some((status, body)) => {
                    received += 1;
                    crate::println!(
                        "64 bytes from {}: icmp_seq={} HTTP {} ({} bytes)",
                        host,
                        seq,
                        status,
                        body.len()
                    );
                }
                None => {
                    crate::println!("no response from {}: icmp_seq={}", host, seq);
                }
            }
            for _ in 0..5_000_000 {
                crate::arch::cpu::wfe();
            }
        }

        crate::println!("--- {} ping statistics ---", host);
        let loss_pct = if transmitted > 0 {
            ((transmitted - received) as f64 / transmitted as f64) * 100.0
        } else {
            100.0
        };
        crate::println!(
            "{} packets transmitted, {} received, {:.0}% packet loss",
            transmitted,
            received,
            loss_pct
        );
        0
    }
}

/// host - DNS lookup
pub(in crate::shell) fn cmd_host(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: host <hostname>\r\n");
        return 1;
    }

    if !net_available() {
        net_unavailable_msg("host");
        return 1;
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        let hostname = args[1];
        crate::println!("Host {}:", hostname);

        match crate::net::dns::resolve(hostname) {
            Some(ip) => {
                crate::println!("  {}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
                crate::println!("  {}", hostname);
                0
            }
            None => {
                crate::println!("host: not found: {}", hostname);
                1
            }
        }
    }
    #[cfg(feature = "qemu_raspi5b")]
    {
        // In QEMU mode, do a simple HTTP connectivity check
        let hostname = args[1];
        crate::println!("Host {}:", hostname);

        let url = if hostname.starts_with("http://") || hostname.starts_with("https://") {
            alloc::string::String::from(hostname)
        } else {
            alloc::format!("http://{}/", hostname)
        };

        match crate::net::fetch_url(&url) {
            Some((status, body)) => {
                crate::println!(
                    "  {} is reachable (HTTP {}, {} bytes)",
                    hostname,
                    status,
                    body.len()
                );
                crate::println!("  (resolved via lobster-net MMIO proxy)");
                0
            }
            None => {
                crate::println!("host: cannot reach {}", hostname);
                1
            }
        }
    }
}

/// netstat - show network status
pub(in crate::shell) fn cmd_netstat() -> i32 {
    if !net_available() {
        net_unavailable_msg("netstat");
        return 0;
    }

    #[cfg(not(feature = "qemu_raspi5b"))]
    {
        crate::println!("Active Internet connections (w/o servers)");
        crate::println!("Proto Recv-Q Send-Q Local Address     Foreign Address    State");
        crate::println!("Active UNIX domain sockets (w/o servers)");
        crate::println!("Proto RefCnt Flags   Type    State    I-Node  Path");
    }

    #[cfg(feature = "qemu_raspi5b")]
    {
        crate::println!("Active Internet connections (w/o servers)");
        crate::println!("Proto Recv-Q Send-Q Local Address     Foreign Address    State");
        crate::println!("  lobster-net MMIO proxy at 0x7D009000  http://*          ESTABLISHED");
        crate::println!("  (all HTTP traffic proxied via host curl)");
        crate::println!();
        crate::println!("Active UNIX domain sockets (w/o servers)");
        crate::println!("Proto RefCnt Flags   Type    State    I-Node  Path");
    }
    0
}

/// Text editor (vi/ed/edit/nano) — simple line-based editor
/// GitHub CLI (gh) — lightweight GitHub API client over the lobster-net proxy.
/// Token is stored in /etc/github_token (a VFS file). Because the lobster-net
/// device terminates TLS on the host via curl, HTTPS to api.github.com works.
/// Commands: auth login|status|logout, api <endpoint>, repo list [owner], user
pub(in crate::shell) const GH_TOKEN_PATH: &str = "/etc/github_token";

pub(in crate::shell) fn gh_read_token() -> Option<alloc::string::String> {
    match crate::fs::vfs::read_file(GH_TOKEN_PATH) {
        Ok(data) => {
            let trimmed = data
                .iter()
                .copied()
                .take_while(|&b| b != b'\n' && b != b'\r' && b != b' ' && b != b'\t')
                .collect::<alloc::vec::Vec<u8>>();
            if trimmed.is_empty() {
                None
            } else {
                alloc::string::String::from_utf8(trimmed).ok()
            }
        }
        Err(_) => None,
    }
}

pub(in crate::shell) fn gh_write_token(token: &str) -> bool {
    crate::fs::vfs::write_file(GH_TOKEN_PATH, token.as_bytes()).is_ok()
}

/// GET an api.github.com endpoint through the lobster-net proxy, using the
/// stored token if present. Prints status and returns the raw body.
pub(in crate::shell) fn gh_get(endpoint: &str) -> Option<alloc::vec::Vec<u8>> {
    let url = alloc::format!("https://api.github.com{}", endpoint);
    if let Some(token) = gh_read_token() {
        crate::drivers::lobster_net::http_fetch_auth(&url, &token)
    } else {
        crate::drivers::lobster_net::http_fetch(&url)
    }
}

pub(in crate::shell) fn cmd_gh(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 || args[1] == "help" {
        out.puts("Usage: gh <command> [args]\r\n");
        out.puts("  gh auth login     Save a GitHub Personal Access Token\r\n");
        out.puts("  gh auth status    Show login state\r\n");
        out.puts("  gh auth logout    Remove the saved token\r\n");
        out.puts("  gh api <endpoint> GET https://api.github.com<endpoint>\r\n");
        out.puts("  gh repo list [owner]  List an owner's public repos\r\n");
        out.puts("  gh user           Show the authenticated user (needs token)\r\n");
        return if argc < 2 { 1 } else { 0 };
    }

    if !net_available() {
        net_unavailable_msg("gh");
        return 1;
    }

    match args[1] {
        "auth" => {
            if argc < 3 {
                out.puts("Usage: gh auth <login|status|logout>\r\n");
                return 1;
            }
            match args[2] {
                "login" => {
                    out.puts("Paste your GitHub Personal Access Token (SCAN / repo scope): ");
                    let mut buf = [0u8; 256];
                    let saved_echo = crate::drivers::serial_input::echo_enabled();
                    crate::drivers::serial_input::set_echo(false);
                    let Some(len) = read_line_blocking(&mut buf) else {
                        return 1;
                    };
                    crate::drivers::serial_input::set_echo(saved_echo);
                    let token = core::str::from_utf8(&buf[..len]).unwrap_or("").trim();
                    if token.is_empty() {
                        out.puts("gh: no token entered\r\n");
                        return 1;
                    }
                    // Validate token charset matches the device allowlist
                    let ok = token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'.');
                    if !ok {
                        out.puts("gh: token contains unsupported characters\r\n");
                        return 1;
                    }
                    if gh_write_token(token) {
                        crate::println!("");
                        crate::println!("✓ Authenticated. Token saved to /etc/github_token");
                        crate::println!("  Test with: gh api /user  or  gh user");
                        0
                    } else {
                        crate::println!("gh: failed to save token to /etc/github_token");
                        1
                    }
                }
                "status" => {
                    if gh_read_token().is_some() {
                        crate::println!("Logged in to GitHub (token present in /etc/github_token)");
                    } else {
                        crate::println!("Not logged in. Run: gh auth login");
                    }
                    0
                }
                "logout" => {
                    if crate::fs::vfs::remove(GH_TOKEN_PATH).is_ok() {
                        crate::println!("Logged out. Removed /etc/github_token");
                    } else {
                        crate::println!("No token to revoke (already logged out)");
                    }
                    0
                }
                _ => {
                    crate::println!("gh auth: unknown subcommand '{}'", args[2]);
                    1
                }
            }
        }
        "user" => match gh_get("/user") {
            Some(body) => {
                let s = core::str::from_utf8(&body).unwrap_or("<binary>");
                crate::println!("{}", s);
                0
            }
            None => {
                crate::println!("gh: request failed (are you logged in? see 'gh auth status')");
                1
            }
        },
        "api" => {
            if argc < 3 {
                Uart10::puts(
                    "Usage: gh api <endpoint>   e.g. gh api /repos/jlaportebot/lobster-os\r\n",
                );
                return 1;
            }
            let mut endpoint = alloc::string::String::from(args[2]);
            if !endpoint.starts_with('/') {
                endpoint.insert(0, '/');
            }
            match gh_get(&endpoint) {
                Some(body) => {
                    let s = core::str::from_utf8(&body).unwrap_or("<binary>");
                    crate::println!("{}", s);
                    0
                }
                None => {
                    crate::println!("gh: request failed (check endpoint / token)");
                    1
                }
            }
        }
        "repo" => {
            if argc < 3 || args[2] != "list" {
                Uart10::puts("Usage: gh repo list [owner]  (defaults to /user/repos)\r\n");
                return 1;
            }
            let endpoint = if argc >= 4 {
                alloc::format!("/users/{}/repos", args[3])
            } else {
                alloc::string::String::from("/user/repos")
            };
            match gh_get(&endpoint) {
                Some(body) => {
                    let s = core::str::from_utf8(&body).unwrap_or("<binary>");
                    crate::println!("{}", s);
                    0
                }
                None => {
                    crate::println!("gh: failed to list repos");
                    1
                }
            }
        }
        _ => {
            crate::println!("gh: unknown command '{}' (see 'gh help')", args[1]);
            1
        }
    }
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_ifconfig(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    cmd_ifconfig_legacy(out);
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_ping(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_ping_legacy(args, argc, out);
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_arp(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_arp(args, argc, out);
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_dhcp(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_dhcp(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_dhcp_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("DHCP not available on x86_64.\r\n");
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_dns(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_dns(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_dns_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("DNS not available on x86_64.\r\n");
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_net(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_net(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_net_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("Network commands not available on x86_64.\r\n");
    0
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_wifi(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_wifi(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_wifi_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("WiFi not available on x86_64.\r\n");
    0
}

fn bi_gh(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;
    cmd_gh(args, argc, out)
}

fn bi_curl(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_curl(args, argc)
}

fn bi_wget(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_wget(args, argc)
}

fn bi_ip(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_ip(args, argc)
}

#[cfg(feature = "qemu")]
fn bi_ifconfig_2(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_ifconfig(args, argc)
}

#[cfg(feature = "qemu")]
fn bi_ping_2(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_ping(args, argc)
}

fn bi_host(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_host(args, argc)
}

fn bi_netstat(_ctx: &Ctx) -> i32 {
    cmd_netstat()
}

fn bi_ipconfig(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_ifconfig(args, argc)
}
