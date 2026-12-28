use super::helpers::{default_shell, has_compose_file, push_unique_option, slugify};
use super::{CommandOption, DetectedProject};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn parse_cargo_package_name(cargo_toml: &str) -> Option<String> {
    let mut in_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && trimmed.starts_with("name")
            && let Some((_, rhs)) = trimmed.split_once('=')
        {
            let name = rhs.trim().trim_matches('"').trim_matches('\'');
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn extract_toml_quoted_strings(segment: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = segment.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let mut val = String::new();
            for next_ch in chars.by_ref() {
                if next_ch == quote {
                    break;
                }
                val.push(next_ch);
            }
            if !val.is_empty() {
                out.push(val);
            }
        }
    }
    out
}

fn parse_cargo_workspace_members(cargo_toml: &str, root: &Path) -> Vec<PathBuf> {
    let mut in_workspace = false;
    let mut collecting_members = false;
    let mut members_buf = String::new();

    for line in cargo_toml.lines() {
        let no_comment = line.split('#').next().unwrap_or("");
        let trimmed = no_comment.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
            in_workspace = trimmed == "[workspace]";
            collecting_members = false;
            continue;
        }
        if !in_workspace {
            continue;
        }

        if !collecting_members {
            if let Some(rest) = trimmed.strip_prefix("members") {
                let after_key = rest.trim_start();
                if let Some(rhs) = after_key.strip_prefix('=') {
                    let rhs_trimmed = rhs.trim_start();
                    members_buf.push_str(rhs_trimmed);
                    members_buf.push('\n');
                    if rhs_trimmed.contains(']') {
                        break;
                    }
                    collecting_members = true;
                }
            }
        } else {
            members_buf.push_str(trimmed);
            members_buf.push('\n');
            if trimmed.contains(']') {
                break;
            }
        }
    }

    let patterns = extract_toml_quoted_strings(&members_buf);
    let mut member_dirs = Vec::new();
    let mut seen_dirs = HashSet::new();

    for pattern in patterns {
        let cleaned = pattern.trim().trim_end_matches('/');
        if let Some(prefix) = cleaned.strip_suffix("/*") {
            let base = root.join(prefix);
            if let Ok(entries) = fs::read_dir(base) {
                let mut subdirs: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok().map(|entry| entry.path()))
                    .filter(|p| p.is_dir() && p.join("Cargo.toml").is_file())
                    .collect();
                subdirs.sort();
                for dir in subdirs {
                    if seen_dirs.insert(dir.clone()) {
                        member_dirs.push(dir);
                    }
                }
            }
        } else {
            let dir = root.join(cleaned);
            if dir.is_dir() && dir.join("Cargo.toml").is_file() && seen_dirs.insert(dir.clone()) {
                member_dirs.push(dir);
            }
        }
    }

    member_dirs
}

struct CargoCrateInfo {
    pkg_name: String,
    has_lib: bool,
    bins: Vec<String>,
    is_tauri: bool,
    is_web: bool,
}

fn inspect_cargo_crate_bins(crate_dir: &Path) -> Option<CargoCrateInfo> {
    let raw = fs::read_to_string(crate_dir.join("Cargo.toml")).ok()?;
    let pkg_name = parse_cargo_package_name(&raw)?;
    let lower = raw.to_ascii_lowercase();
    let is_tauri = lower.contains("tauri") || crate_dir.join("tauri.conf.json").is_file();
    let is_web = ["axum", "actix-web", "rocket", "warp", "salvo", "poem"]
        .iter()
        .any(|k| lower.contains(k));

    let mut has_lib = crate_dir.join("src").join("lib.rs").is_file();
    let mut bins = Vec::new();
    let mut section = String::new();

    for line in raw.lines() {
        let trimmed = line.split('#').next().unwrap_or("").trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("[[") || trimmed.starts_with('[') {
            section = trimmed.to_string();
            if trimmed == "[lib]" {
                has_lib = true;
            }
            continue;
        }
        if section == "[[bin]]"
            && trimmed.starts_with("name")
            && let Some((_, rhs)) = trimmed.split_once('=')
        {
            let name = rhs.trim().trim_matches('"').trim_matches('\'');
            if !name.is_empty() && !bins.iter().any(|b| b == name) {
                bins.push(name.to_string());
            }
        }
    }

    if crate_dir.join("src").join("main.rs").is_file()
        && !bins.iter().any(|b| b == &pkg_name)
        && bins.is_empty()
    {
        bins.push(pkg_name.clone());
    }

    let bin_dir = crate_dir.join("src").join("bin");
    if bin_dir.is_dir()
        && let Ok(entries) = fs::read_dir(bin_dir)
    {
        let mut extra_bins = Vec::new();
        for entry in entries.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs") {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    extra_bins.push(stem.to_string());
                }
            } else if p.is_dir()
                && p.join("main.rs").is_file()
                && let Some(name) = p.file_name().and_then(|s| s.to_str())
            {
                extra_bins.push(name.to_string());
            }
        }
        extra_bins.sort();
        for b in extra_bins {
            if !bins.iter().any(|existing| existing == &b) {
                bins.push(b);
            }
        }
    }

    Some(CargoCrateInfo {
        pkg_name,
        has_lib,
        bins,
        is_tauri,
        is_web,
    })
}

pub(super) fn detect_rust_project(
    path: &Path,
    cwd: String,
    folder_name: &str,
    en: bool,
) -> Option<DetectedProject> {
    let cargo_path = path.join("Cargo.toml");
    if !cargo_path.is_file() {
        return None;
    }

    let raw = fs::read_to_string(&cargo_path).unwrap_or_default();
    let pkg_name = parse_cargo_package_name(&raw);
    let is_workspace = raw.lines().any(|l| l.trim() == "[workspace]");

    if is_workspace && pkg_name.is_none() {
        let member_dirs = parse_cargo_workspace_members(&raw, path);
        let mut priority_opts = Vec::new();
        let mut other_opts = Vec::new();

        for dir in &member_dirs {
            let Some(info) = inspect_cargo_crate_bins(dir) else {
                continue;
            };
            if info.bins.is_empty() {
                continue;
            }
            let url = if info.is_web {
                Some("http://localhost:8080".to_string())
            } else {
                None
            };
            let use_pkg_only = info.bins.len() == 1 && !info.has_lib;

            for bin_name in &info.bins {
                let cmd = if use_pkg_only {
                    format!("cargo run -p {}", info.pkg_name)
                } else {
                    format!("cargo run -p {} --bin {}", info.pkg_name, bin_name)
                };
                let label = if info.is_tauri {
                    format!("{} (Tauri)", info.pkg_name)
                } else {
                    bin_name.clone()
                };
                let opt = CommandOption {
                    id: slugify(bin_name),
                    label,
                    command: cmd,
                    cwd: None,
                    url: url.clone(),
                };
                if info.is_tauri || info.is_web {
                    priority_opts.push(opt);
                } else {
                    other_opts.push(opt);
                }
            }
        }

        let mut binary_opts = Vec::new();
        let mut seen_bins: HashSet<(String, String)> = HashSet::new();
        for opt in priority_opts.into_iter().chain(other_opts) {
            push_unique_option(&mut binary_opts, &mut seen_bins, opt);
        }

        let mut alternatives = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for opt in &binary_opts {
            push_unique_option(&mut alternatives, &mut seen, opt.clone());
        }
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "cargo-test".to_string(),
                label: "cargo test".to_string(),
                command: "cargo test".to_string(),
                cwd: None,
                url: None,
            },
        );
        if has_compose_file(path) {
            push_unique_option(
                &mut alternatives,
                &mut seen,
                CommandOption {
                    id: "docker-compose".to_string(),
                    label: "Docker Compose".to_string(),
                    command: "docker compose up".to_string(),
                    cwd: None,
                    url: None,
                },
            );
        }

        let primary_command = binary_opts
            .first()
            .map(|o| o.command.clone())
            .unwrap_or_else(|| "cargo test".to_string());
        let url = binary_opts.iter().find_map(|o| o.url.clone());
        let commands = if binary_opts.len() >= 2 {
            binary_opts
        } else {
            Vec::new()
        };
        let summary = match (en, commands.len() >= 2) {
            (true, true) => format!(
                "Detected Rust (Cargo Workspace) project with {} runnable binaries",
                commands.len()
            ),
            (true, false) => format!(
                "Detected Rust (Cargo Workspace) project, default command \"{}\"",
                primary_command
            ),
            (false, true) => format!(
                "已识别为 Rust (Cargo Workspace) 项目，共发现 {} 个可执行二进制",
                commands.len()
            ),
            (false, false) => format!(
                "已识别为 Rust (Cargo Workspace) 项目，默认命令「{}」",
                primary_command
            ),
        };

        return Some(DetectedProject {
            cwd,
            suggested_id: slugify(folder_name),
            suggested_name: folder_name.to_string(),
            project_type: "Rust (Cargo Workspace)".to_string(),
            group: Some("Backend".to_string()),
            shell: default_shell(),
            command: primary_command,
            url,
            package_manager: Some("cargo".to_string()),
            alternatives,
            commands,
            summary,
        });
    }

    let pkg_name = pkg_name.unwrap_or_else(|| folder_name.to_string());
    let crate_info = inspect_cargo_crate_bins(path);
    let lower = raw.to_ascii_lowercase();
    let is_web = ["axum", "actix-web", "rocket", "warp", "salvo", "poem"]
        .iter()
        .any(|k| lower.contains(k));
    let url = if is_web {
        Some("http://localhost:8080".to_string())
    } else {
        None
    };

    let mut alternatives = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut multi_commands = Vec::new();

    if let Some(info) = crate_info.as_ref().filter(|i| i.bins.len() >= 2) {
        let mut seen_bins: HashSet<(String, String)> = HashSet::new();
        for bin_name in &info.bins {
            let opt = CommandOption {
                id: slugify(bin_name),
                label: bin_name.clone(),
                command: format!("cargo run --bin {}", bin_name),
                cwd: None,
                url: url.clone(),
            };
            push_unique_option(&mut alternatives, &mut seen, opt.clone());
            push_unique_option(&mut multi_commands, &mut seen_bins, opt);
        }
    } else {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "cargo-run".to_string(),
                label: "cargo run".to_string(),
                command: "cargo run".to_string(),
                cwd: None,
                url: url.clone(),
            },
        );
    }

    push_unique_option(
        &mut alternatives,
        &mut seen,
        CommandOption {
            id: "cargo-watch".to_string(),
            label: "cargo watch".to_string(),
            command: "cargo watch -x run".to_string(),
            cwd: None,
            url: url.clone(),
        },
    );
    push_unique_option(
        &mut alternatives,
        &mut seen,
        CommandOption {
            id: "cargo-test".to_string(),
            label: "cargo test".to_string(),
            command: "cargo test".to_string(),
            cwd: None,
            url: None,
        },
    );
    if has_compose_file(path) {
        push_unique_option(
            &mut alternatives,
            &mut seen,
            CommandOption {
                id: "docker-compose".to_string(),
                label: "Docker Compose".to_string(),
                command: "docker compose up".to_string(),
                cwd: None,
                url: None,
            },
        );
    }

    let primary_command = multi_commands
        .first()
        .map(|o| o.command.clone())
        .unwrap_or_else(|| "cargo run".to_string());
    let summary = match (en, multi_commands.len() >= 2) {
        (true, true) => format!(
            "Detected Rust (Cargo) project with {} binary targets",
            multi_commands.len()
        ),
        (true, false) => "Detected Rust (Cargo) project, configured cargo run".to_string(),
        (false, true) => format!(
            "已识别为 Rust (Cargo) 项目，共发现 {} 个二进制入口",
            multi_commands.len()
        ),
        (false, false) => "已识别为 Rust (Cargo) 项目，已自动配置 cargo run".to_string(),
    };

    Some(DetectedProject {
        cwd,
        suggested_id: slugify(&pkg_name),
        suggested_name: pkg_name,
        project_type: "Rust (Cargo)".to_string(),
        group: Some("Backend".to_string()),
        shell: default_shell(),
        command: primary_command,
        url,
        package_manager: Some("cargo".to_string()),
        alternatives,
        commands: multi_commands,
        summary,
    })
}
