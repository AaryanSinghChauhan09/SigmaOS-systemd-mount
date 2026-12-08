#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! SigmaOS-systemd-mount: mount unit management.
//!
//! - `/proc/self/mountinfo` parser (kernel mount table).
//! - Mount unit name escaping: `/` → `-`, other chars → `\xHH`.
//! - `findmnt` backend for human-readable output.
//! - `.mount`/`.automount`/`.swap` unit file discovery + parse.
//! - Mount status: active (in mountinfo) vs dead (unit exists, not mounted).
//!
//! Env: `SIGMAOS_FINDMNT`, `SIGMAOS_UNIT_DIRS`, `SIGMAOS_MOUNTINFO`.

use std::io;
use std::path::PathBuf;
use std::process::Command;

fn findmnt_bin() -> String {
    std::env::var("SIGMAOS_FINDMNT").unwrap_or_else(|_| "findmnt".into())
}

fn unit_dirs() -> Vec<PathBuf> {
    if let Ok(v) = std::env::var("SIGMAOS_UNIT_DIRS") {
        return v.split(':').map(PathBuf::from).collect();
    }
    [
        "/etc/systemd/system",
        "/run/systemd/system",
        "/usr/lib/systemd/system",
        "/lib/systemd/system",
    ]
    .iter()
    .map(PathBuf::from)
    .collect()
}

fn mountinfo_path() -> PathBuf {
    std::env::var("SIGMAOS_MOUNTINFO")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/proc/self/mountinfo"))
}

/// A parsed mountinfo entry.
#[derive(Debug, Clone)]
pub struct MountInfo {
    /// Mount ID.
    pub id: u32,
    /// Parent mount ID.
    pub parent_id: u32,
    /// Major:minor device.
    pub dev: String,
    /// Root within filesystem.
    pub root: String,
    /// Mount point.
    pub mountpoint: String,
    /// Mount options (VFS).
    pub options: Vec<String>,
    /// Optional fields (shared:/master:/propagate_from:/unbindable).
    pub optional: Vec<String>,
    /// Filesystem type.
    pub fstype: String,
    /// Mount source.
    pub source: String,
    /// Superblock options.
    pub super_options: Vec<String>,
}

impl MountInfo {
    /// Whether mounted read-only.
    pub fn is_readonly(&self) -> bool {
        self.options.iter().any(|o| o == "ro")
    }
    /// Whether a specific option is set.
    pub fn has_option(&self, opt: &str) -> bool {
        self.options.iter().any(|o| o == opt) || self.super_options.iter().any(|o| o == opt)
    }
}

/// Parse /proc/self/mountinfo.
pub fn parse_mountinfo(text: &str) -> Vec<MountInfo> {
    let mut out = Vec::new();
    for line in text.lines() {
        // format: id parent dev root mountpoint opts optional - fstype source superopts
        let Some(dash) = line.find(" - ") else {
            continue;
        };
        let before = &line[..dash];
        let after = &line[dash + 3..];
        let parts: Vec<&str> = before.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        let id: u32 = parts[0].parse().unwrap_or(0);
        let parent_id: u32 = parts[1].parse().unwrap_or(0);
        let dev = parts[2].to_string();
        // root and mountpoint may contain \040 escapes — parts[3], parts[4]
        let root = unescape(parts[3]);
        let mountpoint = unescape(parts[4]);
        let options: Vec<String> = parts[5].split(',').map(String::from).collect();
        let optional: Vec<String> = parts[6..].iter().map(|s| s.to_string()).collect();
        let after_parts: Vec<&str> = after.split_whitespace().collect();
        if after_parts.len() < 3 {
            continue;
        }
        out.push(MountInfo {
            id,
            parent_id,
            dev,
            root,
            mountpoint,
            options,
            optional,
            fstype: after_parts[0].to_string(),
            source: after_parts[1].to_string(),
            super_options: after_parts[2].split(',').map(String::from).collect(),
        });
    }
    out
}

/// Unescape mountinfo octal escapes (\040 = space, \011 = tab, \012 = newline, \134 = backslash).
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let oct = &s[i + 1..i + 4];
            if let Ok(v) = u8::from_str_radix(oct, 8) {
                out.push(v as char);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Load mountinfo from file (or default path).
pub fn load_mountinfo() -> io::Result<Vec<MountInfo>> {
    let text = std::fs::read_to_string(mountinfo_path())?;
    Ok(parse_mountinfo(&text))
}

/// Escape a path for a unit name, systemd-escape(1) style: leading `/`
/// produces no leading `-`, interior `/` → `-`, other specials → `\xHH`.
/// `/` alone escapes to `-`.
pub fn escape_mount_path(path: &str) -> String {
    let mut out = String::new();
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && !path.is_empty() {
        return "-".into();
    }
    for b in trimmed.bytes() {
        match b {
            b'/' => out.push('-'),
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'.' | b'-' => out.push(b as char),
            _ => out.push_str(&format!("\\x{b:02x}")),
        }
    }
    if out.starts_with('-') && out.len() > 1 {
        out.remove(0);
    }
    out
}

/// Unit name for a mount point (e.g. `/home/user` → `home-user.mount`).
pub fn mount_unit_name(path: &str) -> String {
    format!("{}.mount", escape_mount_path(path))
}

/// Swap unit name.
pub fn swap_unit_name(device: &str) -> String {
    format!("{}.swap", escape_mount_path(device))
}

/// Find mount by mountpoint.
pub fn find_mount<'a>(mounts: &'a [MountInfo], path: &str) -> Option<&'a MountInfo> {
    mounts.iter().find(|m| m.mountpoint == path)
}

/// Children of a mount point (direct children only).
pub fn child_mounts<'a>(mounts: &'a [MountInfo], parent: &str) -> Vec<&'a MountInfo> {
    mounts
        .iter()
        .filter(|m| {
            m.mountpoint != parent
                && m.mountpoint
                    .starts_with(&format!("{}/", parent.trim_end_matches('/')))
                && !m.mountpoint[parent.len()..].contains('/')
        })
        .collect()
}

/// `findmnt` output for a path (TARGET SOURCE FSTYPE OPTIONS...).
pub fn findmnt(path: &str) -> io::Result<String> {
    let out = Command::new(findmnt_bin())
        .args([
            "--noheadings",
            "--output",
            "TARGET,SOURCE,FSTYPE,OPTIONS",
            path,
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("findmnt {path} failed")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `findmnt -R` recursive tree for a mount point.
pub fn findmnt_tree(path: &str) -> io::Result<String> {
    let out = Command::new(findmnt_bin())
        .args([
            "--noheadings",
            "-R",
            "--output",
            "TARGET,SOURCE,FSTYPE,OPTIONS",
            path,
        ])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!("findmnt -R {path} failed")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Parse `findmnt -o TARGET,SOURCE,FSTYPE,OPTIONS` output into rows.
pub fn parse_findmnt(out: &str) -> Vec<(String, String, String, String)> {
    let mut v = Vec::new();
    for line in out.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        // columns separated by whitespace; target may contain spaces? rare.
        // split into 4 fields: target source fstype options(rest)
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() >= 4 {
            v.push((
                parts[0].to_string(),
                parts[1].to_string(),
                parts[2].to_string(),
                parts[3..].join(" "),
            ));
        }
    }
    v
}

/// Mount unit file: parse minimal .mount directives.
#[derive(Debug, Clone, Default)]
pub struct MountUnit {
    /// Unit name.
    pub name: String,
    /// What= (mount source spec).
    pub what: Option<String>,
    /// Where= (mount point).
    pub where_: Option<String>,
    /// Type= (fstype).
    pub type_: Option<String>,
    /// Options=.
    pub options: Option<String>,
    /// SloppyOptions=.
    pub sloppy_options: bool,
    /// LazyUnmount=.
    pub lazy_unmount: bool,
    /// ForceUnmount=.
    pub force_unmount: bool,
    /// ReadWriteOnly=.
    pub read_write_only: bool,
    /// TimeoutSec=.
    pub timeout_sec: Option<u64>,
}

/// Parse a .mount unit file.
pub fn parse_mount_unit(name: &str, text: &str) -> MountUnit {
    let mut m = MountUnit {
        name: name.to_string(),
        ..Default::default()
    };
    let mut section = String::new();
    for raw in text.lines() {
        let s = raw.trim();
        if s.starts_with('[') {
            section = s.trim_matches(|c| c == '[' || c == ']').to_string();
            continue;
        }
        if s.starts_with('#') || s.starts_with(';') || s.is_empty() || section != "Mount" {
            continue;
        }
        if let Some(eq) = s.find('=') {
            let k = s[..eq].trim();
            let v = s[eq + 1..].trim();
            match k {
                "What" => m.what = Some(v.to_string()),
                "Where" => m.where_ = Some(v.to_string()),
                "Type" => m.type_ = Some(v.to_string()),
                "Options" => m.options = Some(v.to_string()),
                "SloppyOptions" => m.sloppy_options = matches!(v, "yes" | "true" | "1"),
                "LazyUnmount" => m.lazy_unmount = matches!(v, "yes" | "true" | "1"),
                "ForceUnmount" => m.force_unmount = matches!(v, "yes" | "true" | "1"),
                "ReadWriteOnly" => m.read_write_only = matches!(v, "yes" | "true" | "1"),
                "TimeoutSec" => m.timeout_sec = v.parse().ok(),
                _ => {}
            }
        }
    }
    m
}

/// Find .mount unit file by name or mountpoint.
pub fn find_mount_unit(mountpoint_or_name: &str) -> Option<PathBuf> {
    let name = if mountpoint_or_name.contains('/') {
        mount_unit_name(mountpoint_or_name)
    } else if mountpoint_or_name.ends_with(".mount") {
        mountpoint_or_name.to_string()
    } else {
        format!("{mountpoint_or_name}.mount")
    };
    for dir in unit_dirs() {
        let p = dir.join(&name);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Mount status for a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountStatus {
    /// Mounted (in mountinfo).
    Mounted,
    /// Has .mount unit but not mounted.
    Inactive,
    /// No mount, no unit.
    None,
}

/// Status of a mount point.
pub fn mount_status(path: &str) -> io::Result<MountStatus> {
    let mounts = load_mountinfo()?;
    if find_mount(&mounts, path).is_some() {
        return Ok(MountStatus::Mounted);
    }
    if find_mount_unit(path).is_some() {
        return Ok(MountStatus::Inactive);
    }
    Ok(MountStatus::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_mountinfo_sample() {
        let text = "28 34 0:25 / /sys rw,nosuid,nodev,noexec,relatime shared:7 - sysfs sysfs rw\n\
                    29 34 0:26 / /proc rw,nosuid,nodev,noexec,relatime shared:13 - proc proc rw\n";
        let m = parse_mountinfo(text);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].mountpoint, "/sys");
        assert_eq!(m[0].fstype, "sysfs");
        assert!(m[0].options.contains(&"rw".to_string()));
        assert_eq!(m[1].parent_id, 34);
    }

    #[test]
    fn escape_path() {
        assert_eq!(escape_mount_path("/home/user"), "home-user");
        assert_eq!(mount_unit_name("/"), "-.mount");
        assert_eq!(mount_unit_name("/var/lib/docker"), "var-lib-docker.mount");
        assert_eq!(mount_unit_name("/mnt/my disk"), "mnt-my\\x20disk.mount");
    }

    #[test]
    fn unescape_mountinfo() {
        assert_eq!(unescape("/mnt/my\\040disk"), "/mnt/my disk");
        assert_eq!(unescape("/plain"), "/plain");
    }

    #[test]
    fn mount_unit_parse() {
        let text = "[Mount]\nWhat=/dev/sda1\nWhere=/mnt/data\nType=ext4\nOptions=rw,noatime\nLazyUnmount=yes\n";
        let m = parse_mount_unit("mnt-data.mount", text);
        assert_eq!(m.what.as_deref(), Some("/dev/sda1"));
        assert_eq!(m.where_.as_deref(), Some("/mnt/data"));
        assert_eq!(m.type_.as_deref(), Some("ext4"));
        assert!(m.lazy_unmount);
    }

    #[test]
    fn live_mounts() {
        let mounts = load_mountinfo().unwrap();
        assert!(mounts.len() > 10);
        eprintln!("{} mounts", mounts.len());
        // root should be mounted rw or ro
        let root = find_mount(&mounts, "/").unwrap();
        eprintln!("/: fstype={} ro={}", root.fstype, root.is_readonly());
        // findmnt cross-check
        if let Ok(out) = findmnt("/") {
            eprintln!("findmnt /: {out}");
        }
        // status checks
        for p in ["/", "/proc", "/sys", "/nonexistent-xyz"] {
            eprintln!("{p}: {:?}", mount_status(p).unwrap());
        }
    }
}
