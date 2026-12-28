use super::{
    refresh_tray_tooltip, ProjectStatus, PtyOutputEvent, PtyStatusEvent, PtyUrlEvent,
    SessionConfigSnapshot,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

pub(super) const MAX_HISTORY_BYTES: usize = 256 * 1024;

pub(super) struct SessionHistory {
    pub(super) buf: VecDeque<u8>,
    pub(super) total_bytes: u64,
    pub(super) marks: VecDeque<(u64, u64)>,
}

impl SessionHistory {
    pub(super) fn new() -> Self {
        Self {
            buf: VecDeque::with_capacity(64 * 1024),
            total_bytes: 0,
            marks: VecDeque::new(),
        }
    }
}

pub(super) fn trim_history_buffer(buf: &mut VecDeque<u8>, max_bytes: usize) {
    if buf.len() <= max_bytes {
        return;
    }
    let excess = buf.len() - max_bytes;
    super::pump::trim_prefix(buf, excess);

    // Advance past UTF-8 continuation bytes (10xxxxxx)
    while let Some(&b) = buf.front() {
        if (b & 0xC0) == 0x80 {
            buf.pop_front();
        } else {
            break;
        }
    }

    // Snap to next newline within 512 bytes so replayed output doesn't start mid-ANSI sequence
    let mut newline_idx = None;
    let scan_limit = buf.len().min(512);
    for (idx, &b) in buf.iter().take(scan_limit).enumerate() {
        if b == b'\n' {
            newline_idx = Some(idx);
            break;
        }
    }
    if let Some(idx) = newline_idx {
        buf.drain(..=idx);
    }
}

pub(super) fn strip_ansi_sequences(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    for c in chars.by_ref() {
                        if c == '\x07' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub(super) fn extract_local_url(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    if !(text.contains("http://") || text.contains("https://")) {
        return None;
    }
    let clean = strip_ansi_sequences(&text);
    for scheme in ["http://", "https://"] {
        let mut search_from = 0;
        while let Some(rel) = clean[search_from..].find(scheme) {
            let start = search_from + rel;
            let after_scheme = &clean[start + scheme.len()..];
            let lower = after_scheme.to_ascii_lowercase();
            let (normalized_host, host_len) = if lower.starts_with("localhost:") {
                ("localhost", "localhost".len())
            } else if lower.starts_with("127.0.0.1:") {
                ("127.0.0.1", "127.0.0.1".len())
            } else if lower.starts_with("0.0.0.0:") {
                ("localhost", "0.0.0.0".len())
            } else if lower.starts_with("[::1]:") {
                ("[::1]", "[::1]".len())
            } else {
                search_from = start + scheme.len();
                continue;
            };

            let after_colon = &after_scheme[host_len + 1..];
            let port_str: String = after_colon
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if let Ok(port) = port_str.parse::<u16>()
                && port > 0
            {
                let rest = &after_colon[port_str.len()..];
                let suffix: String = rest
                    .chars()
                    .take_while(|c| {
                        !c.is_whitespace()
                            && !matches!(c, '"' | '\'' | '`' | '<' | '>' | ')' | ']' | ',' | ';')
                    })
                    .collect();
                let clean_suffix = if suffix == "/" { String::new() } else { suffix };
                return Some(format!("{}{}:{}{}", scheme, normalized_host, port, clean_suffix));
            }
            search_from = start + scheme.len();
        }
    }
    None
}

pub fn extract_local_port(url: &str) -> Option<u16> {
    let trimmed = url.trim();
    let after_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))?;
    let authority = after_scheme.split(['/', '?', '#']).next()?;
    let port_part = if let Some(rest) = authority.strip_prefix("[::1]:") {
        rest
    } else {
        let (host, port_str) = authority.split_once(':')?;
        if !matches!(
            host.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "0.0.0.0"
        ) {
            return None;
        }
        port_str
    };
    let digits: String = port_part.chars().take_while(|c| c.is_ascii_digit()).collect();
    let port = digits.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

pub(super) fn flush_output_batch(
    app: &AppHandle,
    id: &str,
    history: &Arc<Mutex<HashMap<String, SessionHistory>>>,
    subscribed_sessions: &Arc<Mutex<HashSet<String>>>,
    detected_urls: &Arc<Mutex<HashMap<String, String>>>,
    batch: &mut Vec<u8>,
) {
    if batch.is_empty() {
        return;
    }

    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default().as_millis() as u64;
    let seq = if let Ok(mut guard) = history.lock() {
        let hist = guard
            .entry(id.to_string())
            .or_insert_with(SessionHistory::new);
        hist.buf.extend(batch.iter().copied());
        trim_history_buffer(&mut hist.buf, MAX_HISTORY_BYTES);
        hist.total_bytes = hist.total_bytes.saturating_add(batch.len() as u64);
        hist.marks.push_back((hist.total_bytes, at));
        let start = hist.total_bytes - hist.buf.len() as u64;
        while hist.marks.len() > 4096 || hist.marks.front().is_some_and(|(seq, _)| *seq <= start) {
            hist.marks.pop_front();
        }
        hist.total_bytes
    } else {
        0
    };

    if let Some(found_url) = extract_local_url(batch)
        && let Ok(mut urls) = detected_urls.lock()
        && urls.get(id) != Some(&found_url)
    {
        urls.insert(id.to_string(), found_url.clone());
        drop(urls);
        emit_url(app, id, Some(found_url));
    }

    let is_subscribed = subscribed_sessions
        .lock()
        .map(|g| g.contains(id))
        .unwrap_or(false);

    if is_subscribed {
        let encoded = BASE64.encode(&batch);
        let _ = app.emit(
            "pty-output",
            PtyOutputEvent {
                at,
                id: id.to_string(),
                data: encoded,
                seq,
            },
        );
    }

    batch.clear();
}

pub(super) fn emit_url(app: &AppHandle, id: &str, url: Option<String>) {
    let _ = app.emit(
        "pty-url-detected",
        PtyUrlEvent {
            id: id.to_string(),
            url,
        },
    );
}

pub(super) fn emit_status(
    app: &AppHandle,
    id: &str,
    status: ProjectStatus,
    exit_code: Option<i32>,
) {
    emit_status_with_snapshot(app, id, status, exit_code, None);
}

pub(super) fn emit_status_with_snapshot(
    app: &AppHandle,
    id: &str,
    status: ProjectStatus,
    exit_code: Option<i32>,
    config_snapshot: Option<SessionConfigSnapshot>,
) {
    let _ = app.emit(
        "pty-status",
        PtyStatusEvent {
            id: id.to_string(),
            status,
            exit_code,
            config_snapshot,
        },
    );
    refresh_tray_tooltip(app);
}
