//! 在 daemon 启动时采集机器的操作系统和 CPU 架构。

use std::sync::OnceLock;

use anycon_protocol::NodeOs;
use sysinfo::System;

static OS: OnceLock<NodeOs> = OnceLock::new();

/// 读取已采集的系统信息。后台任务尚未完成时立即返回 `None`。
pub(crate) fn cached() -> Option<&'static NodeOs> {
    OS.get()
}

/// 采集当前机器的系统信息，每个进程只读一次。在阻塞线程调用。
pub fn get_or_probe() -> &'static NodeOs {
    OS.get_or_init(probe)
}

fn probe() -> NodeOs {
    let version = System::os_version().ok().filter(|v| !v.trim().is_empty());
    #[cfg(windows)]
    let version = version.filter(|v| !v.ends_with(" ()") && !v.starts_with("0 ("));
    let arch = machine_arch().unwrap_or(std::env::consts::ARCH);
    NodeOs {
        name: os_name(version.as_deref()),
        version,
        arch: arch.into(),
        daemon_arch: (arch != std::env::consts::ARCH).then(|| std::env::consts::ARCH.into()),
    }
}

fn os_name(version: Option<&str>) -> String {
    #[cfg(windows)]
    {
        let _ = version;
        System::long_os_version().or_else(|_| System::name()).unwrap_or_else(|_| "Windows".into())
    }
    #[cfg(not(windows))]
    {
        let name = if cfg!(target_os = "macos") {
            "macOS".into()
        } else {
            System::name()
                .unwrap_or_else(|_| if cfg!(target_os = "linux") { "Linux" } else { std::env::consts::OS }.into())
        };
        match version {
            Some(version) => format!("{name} {version}"),
            None => name,
        }
    }
}

#[cfg(any(not(windows), test))]
fn normalize_arch(arch: &str) -> Option<&'static str> {
    match arch {
        "x86_64" | "amd64" => Some("x86_64"),
        "aarch64" | "arm64" => Some("aarch64"),
        "x86" | "ia32" | "i386" | "i486" | "i586" | "i686" => Some("x86"),
        "arm" | "armhf" | "armel" => Some("arm"),
        arch if arch.starts_with("armv") => Some("arm"),
        _ => None,
    }
}

#[cfg(not(windows))]
fn machine_arch() -> Option<&'static str> {
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        let mut translated: libc::c_int = 0;
        let mut len = std::mem::size_of_val(&translated);
        // sysinfo 通过 HW_MACHINE 读取架构，Rosetta 下需要辨认翻译进程。
        let status = unsafe {
            libc::sysctlbyname(
                c"sysctl.proc_translated".as_ptr(),
                (&raw mut translated).cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if status == 0 && translated == 1 {
            return Some("aarch64");
        }
    }
    normalize_arch(&System::cpu_arch())
}

#[cfg(windows)]
fn machine_arch() -> Option<&'static str> {
    use windows_sys::Win32::System::{
        SystemInformation::{
            IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM64, IMAGE_FILE_MACHINE_ARMNT, IMAGE_FILE_MACHINE_I386,
        },
        Threading::{GetCurrentProcess, IsWow64Process2},
    };

    // sysinfo 用 GetSystemInfo，在仿真下会看到进程的架构。读取 IsWow64Process2 的本机架构。
    let mut process = 0;
    let mut native = 0;
    if unsafe { IsWow64Process2(GetCurrentProcess(), &mut process, &mut native) } == 0 {
        return None;
    }
    match native {
        IMAGE_FILE_MACHINE_AMD64 => Some("x86_64"),
        IMAGE_FILE_MACHINE_ARM64 => Some("aarch64"),
        IMAGE_FILE_MACHINE_I386 => Some("x86"),
        IMAGE_FILE_MACHINE_ARMNT => Some("arm"),
        _ => None,
    }
}

/// 显示系统名、版本和机器架构。系统名已有完整版本号时只显示一次。
pub fn display(os: &NodeOs) -> String {
    match os.version.as_deref() {
        Some(version) if !os.name.strip_suffix(version).is_some_and(|prefix| prefix.ends_with(' ')) => {
            format!("{} {version}, {}", os.name, os.arch)
        }
        _ => format!("{}, {}", os.name, os.arch),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_architecture_names() {
        for (arch, expected) in [
            ("amd64", Some("x86_64")),
            ("x86_64", Some("x86_64")),
            ("arm64", Some("aarch64")),
            ("aarch64", Some("aarch64")),
            ("i686", Some("x86")),
            ("x86", Some("x86")),
            ("armv7l", Some("arm")),
            ("arm", Some("arm")),
            ("", None),
            ("unknown", None),
        ] {
            assert_eq!(normalize_arch(arch), expected);
        }
    }

    #[test]
    fn reads_os_and_reports_daemon_arch_only_when_different() {
        let os = get_or_probe();
        assert!(!os.name.trim().is_empty());
        assert!(matches!(os.arch.as_str(), "x86_64" | "aarch64" | "x86" | "arm"));
        assert_eq!(os.daemon_arch.as_deref(), (os.arch != std::env::consts::ARCH).then_some(std::env::consts::ARCH));
        assert!(std::ptr::eq(cached().unwrap(), os));
    }
}
