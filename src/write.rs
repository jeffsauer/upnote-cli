//! Helpers for writing to the UpNote database: UUIDv7 ids, timestamps,
//! and Markdown -> (HTML, plain text) conversion in the shapes UpNote
//! itself stores (title as `<h2>`, paragraphs as `<div>`, etc.).

use std::time::{SystemTime, UNIX_EPOCH};

pub fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn random_bytes(n: usize) -> Vec<u8> {
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let mut buf = vec![0u8; n];
        if f.read_exact(&mut buf).is_ok() {
            return buf;
        }
    }
    // Fallback: mix time, pid and a counter-like seed.
    let mut seed = now_ms() as u64 ^ ((std::process::id() as u64) << 32);
    (0..n)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 32) as u8
        })
        .collect()
}

/// A UUIDv7 (time-ordered, as the current UpNote app generates).
pub fn uuid_v7() -> String {
    let ms = now_ms() as u64;
    let b = random_bytes(10);
    let mut bytes = [0u8; 16];
    bytes[0..6].copy_from_slice(&ms.to_be_bytes()[2..8]);
    bytes[6] = (b[0] & 0x0f) | 0x70; // version 7
    bytes[7] = b[1];
    bytes[8] = (b[2] & 0x3f) | 0x80; // variant 10xx
    bytes[9..16].copy_from_slice(&b[3..10]);
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

pub fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Human size label as UpNote writes it in attachment links: decimal
/// kB/MB with 3 significant figures ("31.3 kB", "726 kB", "7.56 MB").
pub fn size_label(bytes: u64) -> String {
    let (v, unit) = if bytes >= 1_000_000 {
        (bytes as f64 / 1_000_000.0, "MB")
    } else {
        (bytes as f64 / 1_000.0, "kB")
    };
    let s = if v >= 100.0 {
        format!("{v:.0}")
    } else if v >= 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.2}")
    };
    let s = s.trim_end_matches('0').trim_end_matches('.').to_string();
    format!("{s} {unit}")
}

/// Inline Markdown -> HTML, applied to already-escaped text.
fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        let mut best: Option<(usize, u8)> = None;
        for (needle, kind) in [("**", 0u8), ("![", 1), ("[", 2), ("`", 3), ("*", 4)] {
            if let Some(pos) = rest.find(needle) && best.is_none_or(|(p, _)| pos < p) {
                best = Some((pos, kind));
            }
        }
        let Some((pos, kind)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        match kind {
            0 => {
                rest = &rest[2..];
                if let Some(end) = rest.find("**") {
                    out.push_str(&format!("<b>{}</b>", inline(&rest[..end])));
                    rest = &rest[end + 2..];
                } else {
                    out.push_str("**");
                }
            }
            1 => {
                rest = &rest[2..];
                if let Some((alt, url, tail)) = parse_link(rest) {
                    out.push_str(&format!(
                        "<img width=\"100%\" src=\"{}\" alt=\"{}\">",
                        escape_html(&url),
                        escape_html(&alt)
                    ));
                    rest = tail;
                } else {
                    out.push_str("![");
                }
            }
            2 => {
                rest = &rest[1..];
                if let Some((text, url, tail)) = parse_link(rest) {
                    out.push_str(&format!("<a href=\"{}\">{}</a>", escape_html(&url), inline(&text)));
                    rest = tail;
                } else {
                    out.push('[');
                }
            }
            3 => {
                rest = &rest[1..];
                if let Some(end) = rest.find('`') {
                    out.push_str(&format!("<code>{}</code>", &rest[..end]));
                    rest = &rest[end + 1..];
                } else {
                    out.push('`');
                }
            }
            _ => {
                rest = &rest[1..];
                if let Some(end) = rest.find('*') {
                    out.push_str(&format!("<i>{}</i>", inline(&rest[..end])));
                    rest = &rest[end + 1..];
                } else {
                    out.push('*');
                }
            }
        }
    }
    out
}

/// Parse `text](url)` at the start of `s`; returns (text, url, remainder).
fn parse_link(s: &str) -> Option<(String, String, &str)> {
    let close = s.find(']')?;
    let text = &s[..close];
    let after = s[close + 1..].strip_prefix('(')?;
    let end = after.find(')')?;
    Some((text.to_string(), after[..end].to_string(), &after[end + 1..]))
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
    )
}

pub fn is_image_ext_pub(ext: &str) -> bool {
    is_image_ext(ext)
}

/// Strip inline Markdown markers for the plain-text `text` column.
fn plain_inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while !rest.is_empty() {
        // Earliest marker wins: **, ![, [, `, *
        let mut best: Option<(usize, u8)> = None;
        for (needle, kind) in [("**", 0u8), ("![", 1), ("[", 2), ("`", 3), ("*", 4)] {
            if let Some(pos) = rest.find(needle) {
                if best.is_none_or(|(p, _)| pos < p) {
                    best = Some((pos, kind));
                }
            }
        }
        let Some((pos, kind)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        match kind {
            0 => {
                rest = &rest[2..];
                if let Some(end) = rest.find("**") {
                    out.push_str(&plain_inline(&rest[..end]));
                    rest = &rest[end + 2..];
                } else {
                    out.push_str("**");
                }
            }
            1 => {
                rest = &rest[2..];
                if let Some((alt, _url, tail)) = parse_link(rest) {
                    out.push_str(&alt);
                    rest = tail;
                } else {
                    out.push_str("![");
                }
            }
            2 => {
                rest = &rest[1..];
                if let Some((text, _url, tail)) = parse_link(rest) {
                    out.push_str(&plain_inline(&text));
                    rest = tail;
                } else {
                    out.push('[');
                }
            }
            3 => {
                rest = &rest[1..];
                if let Some(end) = rest.find('`') {
                    out.push_str(&rest[..end]);
                    rest = &rest[end + 1..];
                } else {
                    out.push('`');
                }
            }
            _ => {
                rest = &rest[1..];
                if let Some(end) = rest.find('*') {
                    out.push_str(&plain_inline(&rest[..end]));
                    rest = &rest[end + 1..];
                } else {
                    out.push('*');
                }
            }
        }
    }
    out
}

/// Convert Markdown body text into (HTML fragment, plain-text lines).
/// The HTML fragment is what UpNote stores after the `<h2>title</h2>` heading.
pub fn markdown_to_html(md: &str) -> (String, Vec<String>) {
    let mut html = String::new();
    let mut text: Vec<String> = Vec::new();
    let mut para: Vec<String> = Vec::new();
    let mut list: Option<(bool, Vec<String>)> = None; // (ordered, items)

    let flush_para = |para: &mut Vec<String>, html: &mut String, text: &mut Vec<String>| {
        if !para.is_empty() {
            let joined = para.join(" ");
            html.push_str(&format!("<div>{}</div>", inline(&escape_html(&joined))));
            text.push(plain_inline(&joined));
            para.clear();
        }
    };
    let flush_list = |list: &mut Option<(bool, Vec<String>)>, html: &mut String, text: &mut Vec<String>| {
        if let Some((ordered, items)) = list.take() {
            let tag = if ordered { "ol" } else { "ul" };
            html.push_str(&format!("<{tag}>"));
            for item in &items {
                html.push_str(&format!("<li>{}</li>", inline(&escape_html(item))));
                text.push(plain_inline(item));
            }
            html.push_str(&format!("</{tag}>"));
        }
    };

    let mut lines = md.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_end();
        if trimmed.trim_start().starts_with("```") {
            flush_para(&mut para, &mut html, &mut text);
            flush_list(&mut list, &mut html, &mut text);
            let mut code = String::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push_str(&escape_html(l));
                code.push('\n');
            }
            html.push_str(&format!("<pre><code>{}</code></pre>", code.trim_end_matches('\n')));
            for l in code.lines() {
                text.push(l.to_string());
            }
            continue;
        }
        let t = trimmed.trim();
        if t.is_empty() {
            flush_para(&mut para, &mut html, &mut text);
            flush_list(&mut list, &mut html, &mut text);
            continue;
        }
        if let Some(level) = heading_level(t) {
            flush_para(&mut para, &mut html, &mut text);
            flush_list(&mut list, &mut html, &mut text);
            let body = t.trim_start_matches('#').trim();
            html.push_str(&format!("<h{level}>{}</h{level}>", inline(&escape_html(body))));
            text.push(plain_inline(body));
            continue;
        }
        if t == "---" || t == "***" || t == "___" {
            flush_para(&mut para, &mut html, &mut text);
            flush_list(&mut list, &mut html, &mut text);
            html.push_str("<hr>");
            continue;
        }
        if let Some(item) = list_item(t, false) {
            flush_para(&mut para, &mut html, &mut text);
            match &mut list {
                Some((false, items)) => items.push(item),
                _ => {
                    flush_list(&mut list, &mut html, &mut text);
                    list = Some((false, vec![item]));
                }
            }
            continue;
        }
        if let Some(item) = list_item(t, true) {
            flush_para(&mut para, &mut html, &mut text);
            match &mut list {
                Some((true, items)) => items.push(item),
                _ => {
                    flush_list(&mut list, &mut html, &mut text);
                    list = Some((true, vec![item]));
                }
            }
            continue;
        }
        if let Some(body) = t.strip_prefix("> ") {
            flush_para(&mut para, &mut html, &mut text);
            flush_list(&mut list, &mut html, &mut text);
            html.push_str(&format!(
                "<blockquote><div>{}</div></blockquote>",
                inline(&escape_html(body))
            ));
            text.push(plain_inline(body));
            continue;
        }
        flush_list(&mut list, &mut html, &mut text);
        para.push(t.to_string());
    }
    flush_para(&mut para, &mut html, &mut text);
    flush_list(&mut list, &mut html, &mut text);
    (html, text)
}

fn heading_level(t: &str) -> Option<usize> {
    let n = t.chars().take_while(|&c| c == '#').count();
    if (1..=6).contains(&n) && t[n..].starts_with(' ') {
        Some(n)
    } else {
        None
    }
}

fn list_item(t: &str, ordered: bool) -> Option<String> {
    if ordered {
        let digits: usize = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 && t[digits..].starts_with(". ") {
            return Some(t[digits + 2..].trim().to_string());
        }
        None
    } else {
        for p in ["- ", "* ", "+ "] {
            if let Some(rest) = t.strip_prefix(p) {
                return Some(rest.trim().to_string());
            }
        }
        None
    }
}

/// HTML for a non-Markdown attachment, in UpNote's stored shape.
pub fn attachment_html(file_id: &str, name: &str, size: u64, ext: &str) -> String {
    let base = file_id.split("__").next().unwrap_or(file_id);
    if is_image_ext(ext) {
        format!(
            "<img width=\"100%\" src=\"http://localhost:9425/images/{base}.{ext}\">"
        )
    } else {
        format!(
            "<a spellcheck=\"false\" data-file-id=\"{file_id}\" href=\"http://localhost:9425/files/{base}.{ext}\" data-non-editable=\"true\">{name} ({})</a><br>",
            size_label(size)
        )
    }
}

pub fn attachment_text_line(name: &str, size: u64, ext: &str) -> String {
    if is_image_ext(ext) {
        name.to_string()
    } else {
        format!("{name} ({})", size_label(size))
    }
}
