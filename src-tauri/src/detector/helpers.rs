use super::{CommandOption, DetectedProject};
use std::collections::HashSet;
use std::path::Path;

pub(super) fn default_shell() -> Option<String> {
    #[cfg(windows)]
    {
        Some("powershell.exe".to_string())
    }
    #[cfg(not(windows))]
    {
        None
    }
}

pub(super) fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;

    for ch in input.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }

    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed
    }
}

pub(super) fn extract_port_from_command(cmd: &str) -> Option<u16> {
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    for (idx, token) in tokens.iter().enumerate() {
        if let Some(rest) = token.strip_prefix("--port=")
            && let Ok(port) = rest.parse::<u16>()
        {
            return Some(port);
        }
        if let Some(rest) = token.strip_prefix("PORT=")
            && let Ok(port) = rest.parse::<u16>()
        {
            return Some(port);
        }
        if (*token == "--port" || *token == "-p")
            && idx + 1 < tokens.len()
            && let Ok(port) = tokens[idx + 1].parse::<u16>()
        {
            return Some(port);
        }
    }
    None
}

pub(super) fn make_unique_option_id(base: &str, existing: &[CommandOption]) -> String {
    let clean = slugify(base);
    if !existing.iter().any(|o| o.id == clean) {
        return clean;
    }
    let mut idx = 2;
    loop {
        let candidate = format!("{}-{}", clean, idx);
        if !existing.iter().any(|o| o.id == candidate) {
            return candidate;
        }
        idx += 1;
    }
}

pub(super) fn push_unique_option(
    list: &mut Vec<CommandOption>,
    seen: &mut HashSet<(String, String)>,
    mut opt: CommandOption,
) {
    let key = (opt.cwd.clone().unwrap_or_default(), opt.command.clone());
    if seen.insert(key) {
        let base_id = if opt.id.trim().is_empty() {
            opt.label.clone()
        } else {
            opt.id.clone()
        };
        opt.id = make_unique_option_id(&base_id, list);
        list.push(opt);
    }
}

pub(super) fn has_compose_file(path: &Path) -> bool {
    [
        "docker-compose.yml",
        "docker-compose.yaml",
        "compose.yml",
        "compose.yaml",
    ]
    .iter()
    .any(|name| path.join(name).is_file())
}

pub(super) fn short_stack_name(proj: &DetectedProject) -> &'static str {
    if proj.project_type.starts_with("Rust") {
        "Rust"
    } else if proj.project_type.starts_with("Python") {
        "Python"
    } else if proj.project_type.starts_with("Go") {
        "Go"
    } else if proj.project_type.starts_with("Java") {
        "Java"
    } else if proj.project_type.starts_with("Tauri") {
        "Tauri"
    } else if proj.project_type.starts_with("Next") {
        "Next.js"
    } else if proj.project_type.starts_with("Vite") {
        "Vite"
    } else {
        "Node.js"
    }
}

pub(super) fn join_rel_cwd(base: &str, nested: Option<&str>) -> String {
    match nested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sub) => format!("{}/{}", base, sub),
        None => base.to_string(),
    }
}

pub(super) fn primary_options_for_project(proj: &DetectedProject) -> Vec<CommandOption> {
    if !proj.commands.is_empty() {
        return proj.commands.clone();
    }
    let label = proj
        .alternatives
        .first()
        .map(|a| a.label.clone())
        .unwrap_or_else(|| proj.suggested_name.clone());
    vec![CommandOption {
        id: slugify(&label),
        label,
        command: proj.command.clone(),
        cwd: None,
        url: proj.url.clone(),
    }]
}
