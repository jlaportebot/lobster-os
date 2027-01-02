//! Shell commands: hw.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    #[cfg(target_arch = "aarch64")]
    Builtin {
        names: &["audio"],
        run: bi_audio,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["audio"],
        run: bi_audio_2,
        io: Io::Console,
    },
    #[cfg(target_arch = "aarch64")]
    Builtin {
        names: &["gpu"],
        run: bi_gpu,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["gpu"],
        run: bi_gpu_2,
        io: Io::Console,
    },
    Builtin {
        names: &["beep"],
        run: bi_beep,
        io: Io::Console,
    },
    Builtin {
        names: &["play"],
        run: bi_play,
        io: Io::Console,
    },
    #[cfg(target_arch = "aarch64")]
    Builtin {
        names: &["sensors"],
        run: bi_sensors,
        io: Io::Console,
    },
];

pub(in crate::shell) fn cmd_audio(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: audio <beep|tone|stop|vol|status>\r\n");
        return;
    }
    match args[1] {
        "beep" => {
            crate::drivers::audio::beep(1000, 200);
            out.puts("Beep!\r\n");
        }
        "tone" => {
            if argc < 4 {
                out.puts("Usage: audio tone <freq_hz> <duration_ms>\r\n");
                return;
            }
            let freq = parse_u32(args[2]).unwrap_or(440);
            let dur = parse_u32(args[3]).unwrap_or(500);
            crate::drivers::audio::tone(freq, dur, crate::drivers::audio::volume());
            out.puts(&alloc::format!("Tone: {} Hz, {} ms\r\n", freq, dur));
        }
        "stop" => {
            crate::drivers::audio::stop();
            out.puts("Audio stopped.\r\n");
        }
        "vol" => {
            if argc < 3 {
                out.puts(&alloc::format!(
                    "Volume: {}/255\r\n",
                    crate::drivers::audio::volume()
                ));
            } else {
                let v = parse_u32(args[2]).unwrap_or(128);
                let v8 = if v > 255 { 255 } else { v as u8 };
                crate::drivers::audio::set_volume(v8);
                out.puts(&alloc::format!("Volume set: {}/255\r\n", v8));
            }
        }
        "status" => {
            let st = crate::drivers::audio::state();
            out.puts(&alloc::format!(
                "Audio state: {}\r\n",
                match st {
                    crate::drivers::audio::AudioState::Stopped => "stopped",
                    crate::drivers::audio::AudioState::Playing => "playing",
                    crate::drivers::audio::AudioState::Paused => "paused",
                }
            ));
            out.puts(&alloc::format!(
                "Volume: {}/255\r\n",
                crate::drivers::audio::volume()
            ));
            out.puts(&alloc::format!(
                "Buffer count: {}\r\n",
                crate::drivers::audio::buffer_count()
            ));
        }
        _ => out.puts("Usage: audio <beep|tone|stop|vol|status>\r\n"),
    }
}

pub(in crate::shell) fn cmd_gpu(args: &[&str], argc: usize, out: &ShellOut) {
    if argc < 2 {
        out.puts("Usage: gpu <info|status|clock|blank|mode>\r\n");
        return;
    }
    match args[1] {
        "info" => {
            #[cfg(target_arch = "aarch64")]
            let info = crate::drivers::gpu::gpu_info();
            out.puts("GPU Info:\r\n");
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " Firmware: {:#010x}\r\n",
                info.firmware_rev
            ));
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " Board: model={:#x} rev={:#x}\r\n",
                info.board_model,
                info.board_rev
            ));
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " VC mem: {:#x} ({} MB)\r\n",
                info.vc_mem_base,
                info.vc_mem_size / (1024 * 1024)
            ));
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " ARM mem: {:#x} ({} MB)\r\n",
                info.arm_mem_base,
                info.arm_mem_size / (1024 * 1024)
            ));
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " V3D clock: {} MHz\r\n",
                info.v3d_clock / 1_000_000
            ));
            #[cfg(target_arch = "aarch64")]
            out.puts(&alloc::format!(
                " Core clock: {} MHz\r\n",
                info.core_clock / 1_000_000
            ));
            #[cfg(target_arch = "x86_64")]
            out.puts(" GPU info not available on x86_64\r\n");
        }
        "status" => {
            #[cfg(target_arch = "aarch64")]
            crate::drivers::gpu::print_status();
            #[cfg(target_arch = "x86_64")]
            out.puts(" GPU status not available on x86_64\r\n");
        }
        "clock" => {
            if argc < 3 {
                out.puts("Usage: gpu clock <v3d|core|pixel|emmc>\r\n");
                return;
            }
            match args[2] {
                "v3d" => {
                    #[cfg(target_arch = "aarch64")]
                    let clock = crate::drivers::gpu::get_v3d_clock() / 1_000_000;
                    #[cfg(target_arch = "x86_64")]
                    let clock = 0;
                    out.puts(&alloc::format!("V3D clock: {} MHz\r\n", clock));
                }
                "core" => {
                    #[cfg(target_arch = "aarch64")]
                    let clock = crate::drivers::gpu::get_core_clock() / 1_000_000;
                    #[cfg(target_arch = "x86_64")]
                    let clock = 0;
                    out.puts(&alloc::format!("Core clock: {} MHz\r\n", clock));
                }
                "pixel" => {
                    #[cfg(target_arch = "aarch64")]
                    let clock = crate::drivers::gpu::get_pixel_clock() / 1_000_000;
                    #[cfg(target_arch = "x86_64")]
                    let clock = 0;
                    out.puts(&alloc::format!("Pixel clock: {} MHz\r\n", clock));
                }
                "emmc" => {
                    #[cfg(target_arch = "aarch64")]
                    let clock = crate::drivers::gpu::get_emmc_clock() / 1_000_000;
                    #[cfg(target_arch = "x86_64")]
                    let clock = 0;
                    out.puts(&alloc::format!("eMMC clock: {} MHz\r\n", clock));
                }
                _ => out.puts("Unknown clock. Use: v3d, core, pixel, emmc\r\n"),
            }
        }
        "blank" => {
            #[cfg(target_arch = "aarch64")]
            crate::drivers::gpu::blank_screen(true);
            out.puts("Screen blanked.\r\n");
            #[cfg(target_arch = "x86_64")]
            out.puts("Screen blank not available on x86_64.\r\n");
        }
        "mode" => {
            if argc < 5 {
                out.puts("Usage: gpu mode <width> <height> <bpp>\r\n");
                return;
            }
            let w = parse_u32(args[2]).unwrap_or(640);
            let h = parse_u32(args[3]).unwrap_or(480);
            let bpp = parse_u32(args[4]).unwrap_or(32);
            #[cfg(target_arch = "aarch64")]
            if crate::drivers::gpu::configure_display(w, h, bpp, true) {
                out.puts(&alloc::format!("Mode set: {}x{} @ {}bpp\r\n", w, h, bpp));
            } else {
                out.puts("Failed to set mode.\r\n");
            }
            #[cfg(target_arch = "x86_64")]
            out.puts("Display mode not available on x86_64.\r\n");
        }
        _ => out.puts("Usage: gpu <info|status|clock|blank|mode>\r\n"),
    }
}

#[cfg(target_arch = "aarch64")]
fn bi_audio(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_audio(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_audio_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("Audio not available on x86_64.\r\n");
    0
}

#[cfg(target_arch = "aarch64")]
fn bi_gpu(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    cmd_gpu(args, argc, out);
    0
}

#[cfg(target_arch = "x86_64")]
fn bi_gpu_2(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("GPU not available on x86_64.\r\n");
    0
}

fn bi_beep(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        let freq = if argc >= 2 {
            args[1].parse::<u64>().unwrap_or(440_000)
        } else {
            440_000
        };
        let ms = if argc >= 3 {
            args[2].parse::<u64>().unwrap_or(300)
        } else {
            300
        };
        if !crate::drivers::lobster_audio::detect() {
            out.puts("beep: audio device absent\r\n");
        } else {
            let n = crate::drivers::lobster_audio::beep(freq, ms);
            out.puts(&alloc::format!("beep: played {} bytes of PCM\r\n", n));
        }
    }
    0
}

fn bi_play(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;

    #[cfg(target_arch = "aarch64")]
    {
        if argc < 2 {
            out.puts("usage: play <16-bit mono 8kHz raw pcm file>\r\n");
            return 0;
        }
        if !crate::drivers::lobster_audio::detect() {
            out.puts("play: audio device absent\r\n");
            return 0;
        }
        match crate::vfs::api::read_file(args[1]) {
            Ok(data) => {
                let n = crate::drivers::lobster_audio::play_pcm(&data);
                out.puts(&alloc::format!("play: {} bytes\r\n", n));
            }
            Err(e) => out.puts(&alloc::format!(
                "play: read {} failed: {:?}\r\n",
                args[1],
                e
            )),
        }
    }
    0
}

#[cfg(target_arch = "aarch64")]
fn bi_sensors(ctx: &Ctx) -> i32 {
    let out = ctx.out;
    match crate::drivers::pi5::read_temp_mc() {
        Some(mc) => out.puts(&alloc::format!(
            "temp: {}.{:03} C\r\n",
            mc / 1000,
            (mc % 1000).unsigned_abs()
        )),
        None => out.puts("temp: unavailable\r\n"),
    }
    match crate::drivers::pi5::boot_rtc_secs() {
        Some(secs) => out.puts(&alloc::format!("rtc_boot_secs: {}\r\n", secs)),
        None => out.puts("rtc_boot_secs: unavailable\r\n"),
    }
    0
}
