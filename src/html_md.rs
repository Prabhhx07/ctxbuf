use regex::Regex;
use std::sync::OnceLock;

pub fn is_html_content(content_type: &str, body: &str) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("text/html") || ct.contains("application/xhtml") {
        return true;
    }
    let head: String = body.chars().take(512).collect();
    let trimmed = head.trim_start().to_ascii_lowercase();
    trimmed.starts_with("<!doctype html")
        || trimmed.starts_with("<html")
        || trimmed.contains("<head>")
        || trimmed.contains("<body>")
}

fn re_strip_blocks() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?is)<!--[\s\S]*?-->|<script\b[^>]*>[\s\S]*?</script>|<style\b[^>]*>[\s\S]*?</style>|<noscript\b[^>]*>[\s\S]*?</noscript>|<svg\b[^>]*>[\s\S]*?</svg>|<nav\b[^>]*>[\s\S]*?</nav>|<header\b[^>]*>[\s\S]*?</header>|<footer\b[^>]*>[\s\S]*?</footer>").unwrap()
    })
}

fn re_pre_code() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?is)<pre\b[^>]*>\s*(?:<code\b[^>]*>)?([\s\S]*?)(?:</code>\s*)?</pre>")
            .unwrap()
    })
}

fn re_inline_code() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<code\b[^>]*>([\s\S]*?)</code>").unwrap())
}

fn re_heading() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<h([1-6])\b[^>]*>([\s\S]*?)</h[1-6]>").unwrap())
}

fn re_link() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?is)<a\b[^>]*\bhref\s*=\s*["']([^"']+)["'][^>]*>([\s\S]*?)</a>"#).unwrap()
    })
}

fn re_list_item() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?is)<li\b[^>]*>").unwrap())
}

fn re_block_break() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?is)</?(?:p|div|section|article|main|aside|blockquote|tr|br|hr|ul|ol|table|thead|tbody)\b[^>]*>").unwrap()
    })
}

fn re_any_tag() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)<[^>]+>").unwrap())
}

fn decode_entities(s: &str) -> String {
    let mut out = s
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");

    // Decode common numeric entities like &#123; or &#x7B;
    static RE_NUM: OnceLock<Regex> = OnceLock::new();
    let re = RE_NUM.get_or_init(|| Regex::new(r"&#(x[0-9a-fA-F]+|\d+);").unwrap());
    if out.contains("&#") {
        out = re
            .replace_all(&out, |caps: &regex::Captures| {
                let raw = &caps[1];
                let code =
                    if let Some(hex) = raw.strip_prefix('x').or_else(|| raw.strip_prefix('X')) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        raw.parse::<u32>().ok()
                    };
                code.and_then(char::from_u32)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| caps[0].to_string())
            })
            .into_owned();
    }
    out
}

/// Convert raw HTML into clean, heading-preserving Markdown with scripts/nav/chrome stripped.
pub fn html_to_markdown(html: &str) -> String {
    let mut s = re_strip_blocks().replace_all(html, "\n").into_owned();

    s = re_pre_code()
        .replace_all(&s, |caps: &regex::Captures| {
            let inner = decode_entities(&re_any_tag().replace_all(&caps[1], ""));
            format!("\n```\n{}\n```\n", inner.trim())
        })
        .into_owned();

    s = re_inline_code()
        .replace_all(&s, |caps: &regex::Captures| {
            let inner = decode_entities(&re_any_tag().replace_all(&caps[1], ""));
            format!("`{}`", inner.trim())
        })
        .into_owned();

    s = re_heading()
        .replace_all(&s, |caps: &regex::Captures| {
            let level = caps[1].parse::<usize>().unwrap_or(1).clamp(1, 6);
            let text = decode_entities(&re_any_tag().replace_all(&caps[2], ""));
            let hashes = "#".repeat(level);
            format!(
                "\n{hashes} {}\n",
                text.split_whitespace().collect::<Vec<_>>().join(" ")
            )
        })
        .into_owned();

    s = re_link()
        .replace_all(&s, |caps: &regex::Captures| {
            let href = caps[1].trim();
            let text = decode_entities(&re_any_tag().replace_all(&caps[2], ""));
            let clean_text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if clean_text.is_empty() {
                href.to_string()
            } else {
                format!("[{clean_text}]({href})")
            }
        })
        .into_owned();

    s = re_list_item().replace_all(&s, "\n- ").into_owned();
    s = re_block_break().replace_all(&s, "\n").into_owned();
    s = re_any_tag().replace_all(&s, "").into_owned();
    s = decode_entities(&s);

    let mut lines = Vec::new();
    let mut blank_run = 0usize;
    for line in s.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !lines.is_empty() {
                lines.push(String::new());
            }
        } else {
            blank_run = 0;
            lines.push(trimmed.to_string());
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}
