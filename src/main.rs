#![forbid(unsafe_code)]
//! SigmaOS-systemd-mount — mount CLI.
//!
//! Commands:
//!   list                  all mounts from mountinfo
//!   show <path>           mount details for path
//!   tree <path>           findmnt -R recursive tree
//!   status <path>         mounted/inactive/none
//!   unit <path>           mount unit name
//!   parse <file>          parse .mount unit file
//!   children <path>       direct child mounts
//!
//! Env: SIGMAOS_FINDMNT, SIGMAOS_UNIT_DIRS, SIGMAOS_MOUNTINFO.

use std::process::ExitCode;

use systemd_mount::{
    child_mounts, escape_mount_path, find_mount, findmnt, findmnt_tree, load_mountinfo,
    mount_status, mount_unit_name, parse_mount_unit, MountStatus,
};

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("sigmaos-systemd-mount: {msg}");
    ExitCode::from(1)
}

fn usage() -> ExitCode {
    eprintln!("usage: sigmaos-systemd-mount <list|show|tree|status|unit|parse|children> ...");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        return usage();
    };
    match cmd.as_str() {
        "list" => match load_mountinfo() {
            Ok(mounts) => {
                for m in mounts {
                    println!(
                        "{:<40} {:<12} {:<10} {}",
                        m.mountpoint,
                        m.fstype,
                        if m.is_readonly() { "ro" } else { "rw" },
                        m.source
                    );
                }
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "show" => {
            let Some(p) = args.get(1) else { return usage() };
            match load_mountinfo() {
                Ok(mounts) => match find_mount(&mounts, p) {
                    Some(m) => {
                        println!("mountpoint: {}", m.mountpoint);
                        println!("source: {}", m.source);
                        println!("fstype: {}", m.fstype);
                        println!("options: {}", m.options.join(","));
                        println!("super_options: {}", m.super_options.join(","));
                        println!("dev: {} root: {}", m.dev, m.root);
                        println!("id: {} parent: {}", m.id, m.parent_id);
                        println!("readonly: {}", m.is_readonly());
                        println!("optional: {:?}", m.optional);
                        ExitCode::SUCCESS
                    }
                    None => fail(format!("{p} not mounted")),
                },
                Err(e) => fail(e),
            }
        }
        "tree" => {
            let Some(p) = args.get(1) else { return usage() };
            match findmnt_tree(p) {
                Ok(t) => {
                    println!("{t}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "status" => {
            let Some(p) = args.get(1) else { return usage() };
            match mount_status(p) {
                Ok(MountStatus::Mounted) => {
                    println!("mounted");
                    ExitCode::SUCCESS
                }
                Ok(MountStatus::Inactive) => {
                    println!("inactive (unit exists, not mounted)");
                    ExitCode::from(1)
                }
                Ok(MountStatus::None) => {
                    println!("none");
                    ExitCode::from(1)
                }
                Err(e) => fail(e),
            }
        }
        "unit" => {
            let Some(p) = args.get(1) else { return usage() };
            println!("{}", mount_unit_name(p));
            println!("escaped: {}", escape_mount_path(p.trim_end_matches('/')));
            ExitCode::SUCCESS
        }
        "parse" => {
            let Some(f) = args.get(1) else { return usage() };
            match std::fs::read_to_string(f) {
                Ok(text) => {
                    let name = std::path::Path::new(f)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("mount");
                    let m = parse_mount_unit(name, &text);
                    println!("name: {}", m.name);
                    println!("what: {:?}", m.what);
                    println!("where: {:?}", m.where_);
                    println!("type: {:?}", m.type_);
                    println!("options: {:?}", m.options);
                    println!("lazy_unmount: {}", m.lazy_unmount);
                    println!("force_unmount: {}", m.force_unmount);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "children" => {
            let Some(p) = args.get(1) else { return usage() };
            match load_mountinfo() {
                Ok(mounts) => {
                    let kids = child_mounts(&mounts, p);
                    if kids.is_empty() {
                        println!("no child mounts");
                    }
                    for k in kids {
                        println!("{}\t{}\t{}", k.mountpoint, k.fstype, k.source);
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "findmnt" => {
            let p = args.get(1).map(String::as_str).unwrap_or("/");
            match findmnt(p) {
                Ok(t) => {
                    println!("{t}");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        _ => usage(),
    }
}
