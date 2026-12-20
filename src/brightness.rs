//! Screen brightness subsystem integration for tilo.
//!
//! Provides a lightweight, low-overhead interface to query and adjust screen
//! backlight brightness across common Linux backends:
//! - `brightnessctl`
//! - `light`
//! - `xbacklight`
//! - Linux sysfs (`/sys/class/backlight/*`) fallback
//!
//! Designed for near-zero CPU usage:
//! - Probes and caches the active backend lazily via [`OnceLock`].
//! - Executes CLI tools directly without shell (`/bin/sh`) overhead.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Active system brightness backend detected on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrightnessBackend {
    /// `brightnessctl` CLI tool
    Brightnessctl,
    /// `light` CLI tool
    Light,
    /// `xbacklight` CLI tool
    Xbacklight,
    /// Direct Linux `/sys/class/backlight` sysfs interface
    Sysfs,
    /// No supported brightness control found
    None,
}

static DETECTED_BACKEND: OnceLock<BrightnessBackend> = OnceLock::new();
static CACHED_WRITABLE_SYSFS: OnceLock<Option<(PathBuf, u32)>> = OnceLock::new();
static CACHED_READABLE_SYSFS: OnceLock<Option<(PathBuf, u32)>> = OnceLock::new();

fn read_max_brightness(dir: &Path) -> Option<u32> {
    std::fs::read_to_string(dir.join("max_brightness"))
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|&max| max > 0)
}

fn find_writable_sysfs_backlight() -> Option<&'static (PathBuf, u32)> {
    CACHED_WRITABLE_SYSFS
        .get_or_init(|| {
            let dir = find_sysfs_backlight_in(Path::new("/sys/class/backlight"), true)?;
            let max = read_max_brightness(&dir)?;
            Some((dir, max))
        })
        .as_ref()
}

fn find_readable_sysfs_backlight() -> Option<&'static (PathBuf, u32)> {
    CACHED_READABLE_SYSFS
        .get_or_init(|| {
            let dir = find_sysfs_backlight_in(Path::new("/sys/class/backlight"), false)?;
            let max = read_max_brightness(&dir)?;
            Some((dir, max))
        })
        .as_ref()
}

fn find_sysfs_backlight_in(base: &Path, require_writable: bool) -> Option<PathBuf> {
    let entries = std::fs::read_dir(base).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        let brightness_path = dir.join("brightness");
        let max_path = dir.join("max_brightness");
        if !brightness_path.is_file() || !max_path.is_file() {
            continue;
        }
        if !require_writable {
            return Some(dir);
        }
        if std::fs::OpenOptions::new()
            .write(true)
            .open(&brightness_path)
            .is_ok()
        {
            return Some(dir);
        }
    }
    None
}

/// Probes the system for available brightness control tools and returns the preferred backend.
///
/// Priority order:
/// 1. `brightnessctl`
/// 2. `light`
/// 3. `xbacklight`
/// 4. Writable `/sys/class/backlight/*` sysfs node
pub fn detect_backend() -> BrightnessBackend {
    if crate::audio::is_command_available("brightnessctl") {
        BrightnessBackend::Brightnessctl
    } else if crate::audio::is_command_available("light") {
        BrightnessBackend::Light
    } else if crate::audio::is_command_available("xbacklight") {
        BrightnessBackend::Xbacklight
    } else if find_writable_sysfs_backlight().is_some() {
        BrightnessBackend::Sysfs
    } else {
        BrightnessBackend::None
    }
}

/// Returns the cached brightness backend, detecting it on first call.
pub fn get_backend() -> BrightnessBackend {
    *DETECTED_BACKEND.get_or_init(detect_backend)
}

fn run_command_sync(cmd: &str, args: &[&str]) {
    let _ = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

fn run_command_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        None
    }
}

/// Parses `brightnessctl -m` machine-readable output (e.g. `intel_backlight,backlight,1200,50%,2400`).
pub fn parse_brightnessctl_output(out: &str) -> Option<u8> {
    for line in out.lines() {
        if let Some(pct_field) = line.trim().split(',').nth(3)
            && let Some(pct_str) = pct_field.strip_suffix('%')
            && let Ok(pct) = pct_str.trim().parse::<u8>()
        {
            return Some(pct.min(100));
        }
    }
    None
}

/// Parses `light -G` or `xbacklight -get` floating-point percentage output.
pub fn parse_percentage_output(out: &str) -> Option<u8> {
    let val = out.trim().parse::<f32>().ok()?;
    if val.is_nan() || val.is_infinite() {
        return None;
    }
    Some(val.round().clamp(0.0, 100.0) as u8)
}

/// Computes the new sysfs raw brightness value given `current`, `max`, and percentage `delta`.
pub fn compute_sysfs_target(current: u32, max: u32, delta_percent: i8) -> Option<u32> {
    if max == 0 {
        return None;
    }
    let cur_pct = (current as f64 / max as f64) * 100.0;
    let target_pct = (cur_pct + delta_percent as f64).clamp(1.0, 100.0);
    let raw = ((target_pct / 100.0) * max as f64).round() as u32;
    Some(raw.clamp(1, max))
}

/// Queries the current screen brightness percentage (`0..=100`), if available.
pub fn get_brightness() -> Option<u8> {
    match get_backend() {
        BrightnessBackend::Brightnessctl => {
            run_command_stdout("brightnessctl", &["-m"]).as_deref().and_then(parse_brightnessctl_output)
        }
        BrightnessBackend::Light => {
            run_command_stdout("light", &["-G"]).as_deref().and_then(parse_percentage_output)
        }
        BrightnessBackend::Xbacklight => {
            run_command_stdout("xbacklight", &["-get"]).as_deref().and_then(parse_percentage_output)
        }
        BrightnessBackend::Sysfs | BrightnessBackend::None => {
            let (dir, max) = find_readable_sysfs_backlight()?;
            let cur: u32 = std::fs::read_to_string(dir.join("brightness"))
                .ok()?
                .trim()
                .parse()
                .ok()?;
            let pct = ((cur as f64 / *max as f64) * 100.0).round().clamp(0.0, 100.0) as u8;
            Some(pct)
        }
    }
}

#[inline]
fn format_u8_stack(val: u8, buf: &mut [u8; 3]) -> &str {
    let mut n = val;
    let mut i = 3;
    loop {
        i -= 1;
        buf[i] = b'0' + (n % 10);
        n /= 10;
        if n == 0 {
            break;
        }
    }
    std::str::from_utf8(&buf[i..]).unwrap_or("0")
}

/// Adjusts the screen brightness by `delta` percentage points (positive to increase, negative to decrease).
pub fn adjust_brightness(delta: i8) {
    let abs_val = delta.unsigned_abs();
    if abs_val == 0 {
        return;
    }
    match get_backend() {
        BrightnessBackend::Brightnessctl => {
            let mut buf = [0u8; 5];
            let mut digits_buf = [0u8; 3];
            let digits = format_u8_stack(abs_val, &mut digits_buf);
            let dlen = digits.len();
            let arg = if delta >= 0 {
                buf[0] = b'+';
                buf[1..1 + dlen].copy_from_slice(digits.as_bytes());
                buf[1 + dlen] = b'%';
                std::str::from_utf8(&buf[..2 + dlen]).unwrap_or("+5%")
            } else {
                buf[..dlen].copy_from_slice(digits.as_bytes());
                buf[dlen] = b'%';
                buf[dlen + 1] = b'-';
                std::str::from_utf8(&buf[..2 + dlen]).unwrap_or("5%-")
            };
            run_command_sync("brightnessctl", &["set", arg]);
        }
        BrightnessBackend::Light => {
            let flag = if delta >= 0 { "-A" } else { "-U" };
            let mut buf = [0u8; 3];
            let val = format_u8_stack(abs_val, &mut buf);
            run_command_sync("light", &[flag, val]);
        }
        BrightnessBackend::Xbacklight => {
            let flag = if delta >= 0 { "-inc" } else { "-dec" };
            let mut buf = [0u8; 3];
            let val = format_u8_stack(abs_val, &mut buf);
            run_command_sync("xbacklight", &[flag, val]);
        }
        BrightnessBackend::Sysfs => {
            if let Some((dir, max)) = find_writable_sysfs_backlight()
                && let Ok(cur_str) = std::fs::read_to_string(dir.join("brightness"))
                && let Ok(cur) = cur_str.trim().parse::<u32>()
                && let Some(target) = compute_sysfs_target(cur, *max, delta)
            {
                let _ = std::fs::write(dir.join("brightness"), target.to_string());
            }
        }
        BrightnessBackend::None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_brightnessctl_output() {
        let sample = "intel_backlight,backlight,1200,50%,2400\n";
        assert_eq!(parse_brightnessctl_output(sample), Some(50));

        let full = "amdgpu_bl0,backlight,255,100%,255\n";
        assert_eq!(parse_brightnessctl_output(full), Some(100));

        assert_eq!(parse_brightnessctl_output("invalid"), None);
    }

    #[test]
    fn test_parse_percentage_output() {
        assert_eq!(parse_percentage_output("45.67\n"), Some(46));
        assert_eq!(parse_percentage_output("0.00"), Some(0));
        assert_eq!(parse_percentage_output("120.5"), Some(100));
        assert_eq!(parse_percentage_output("not_a_num"), None);
    }

    #[test]
    fn test_compute_sysfs_target() {
        // 500/1000 = 50%, +10% => 600
        assert_eq!(compute_sysfs_target(500, 1000, 10), Some(600));
        // 500/1000 = 50%, -10% => 400
        assert_eq!(compute_sysfs_target(500, 1000, -10), Some(400));
        // Clamped at 1% minimum when decreasing
        assert_eq!(compute_sysfs_target(10, 1000, -20), Some(10));
        // Clamped at max when increasing
        assert_eq!(compute_sysfs_target(950, 1000, 20), Some(1000));
        // Zero max_brightness returns None
        assert_eq!(compute_sysfs_target(0, 0, 5), None);
    }
}
