use crate::shell_parse::{
    command_stem, split_shell_segments, strip_command_wrappers, tokenize_segment,
};
use crate::store::ContextModeStore;
use regex::{Regex, RegexSet};
use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

/// Result of secret redaction over arbitrary text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactionResult {
    pub text: String,
    pub redacted_count: usize,
    pub kinds: Vec<String>,
}

fn extract_lowercase_filename(path: &Path) -> Option<String> {
    let raw = path.file_name()?.to_string_lossy();
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(&raw);
    if leaf.is_empty() {
        None
    } else {
        Some(leaf.to_ascii_lowercase())
    }
}

/// Return a static sensitivity category when `path` targets a secret/credential file.
///
/// Template files (`.env.example`, `.env.sample`, `.env.template`, `.env.dist`, `.env.schema`)
/// and public SSH keys are explicitly allowed and return `None`.
pub fn is_sensitive_path(path: &Path) -> Option<&'static str> {
    let norm = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if norm == ".aws/credentials"
        || norm.ends_with("/.aws/credentials")
        || norm == ".kube/config"
        || norm.ends_with("/.kube/config")
    {
        return Some("credentials_config");
    }

    let name = extract_lowercase_filename(path)?;

    if matches!(
        name.as_str(),
        ".env.example" | ".env.sample" | ".env.template" | ".env.dist" | ".env.schema"
    ) {
        return None;
    }

    if name == ".env" || name == ".envrc" || name.starts_with(".env.") {
        return Some("env_file");
    }

    if (name.ends_with(".pem") && name.len() > 4) || (name.ends_with(".key") && name.len() > 4) {
        return Some("private_key");
    }

    if (name.ends_with(".p12") && name.len() > 4)
        || (name.ends_with(".pfx") && name.len() > 4)
        || (name.ends_with(".kdbx") && name.len() > 5)
        || (name.ends_with(".jks") && name.len() > 4)
    {
        return Some("keystore");
    }

    if matches!(name.as_str(), "id_rsa" | "id_ed25519" | "id_ecdsa") {
        return Some("ssh_key");
    }

    if matches!(name.as_str(), ".npmrc" | ".pypirc" | ".netrc") {
        return Some("credentials_config");
    }

    if matches!(
        name.as_str(),
        "credentials.json" | "secrets.json" | "secrets.yaml" | "secrets.yml"
    ) {
        return Some("secrets_file");
    }

    if name.starts_with("service-account") && name.ends_with(".json") {
        return Some("service_account");
    }

    None
}

fn is_inspection_command(cmd_token: &str) -> bool {
    matches!(
        command_stem(cmd_token).as_str(),
        "cat"
            | "type"
            | "get-content"
            | "gc"
            | "head"
            | "tail"
            | "more"
            | "less"
            | "sed"
            | "awk"
            | "grep"
            | "rg"
            | "findstr"
    )
}

fn is_inline_interpreter(cmd_token: &str) -> bool {
    matches!(
        command_stem(cmd_token).as_str(),
        "python" | "python3" | "py" | "node" | "ruby" | "perl" | "pwsh" | "powershell"
    )
}

fn scan_inline_arg_for_sensitive_path(arg: &str) -> Option<&'static str> {
    for piece in arg.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '\'' | '"' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '='
            )
    }) {
        let cleaned = piece.trim_start_matches('<');
        if !cleaned.is_empty()
            && let Some(kind) = is_sensitive_path(Path::new(cleaned))
        {
            return Some(kind);
        }
    }
    None
}

/// Detect shell inspection commands (`cat`, `type`, `get-content`, inline `python`/`node`/PowerShell,
/// etc.) targeting a sensitive file.
pub fn command_targets_sensitive_path(raw_cmd: &str) -> Option<&'static str> {
    for segment in split_shell_segments(raw_cmd) {
        let tokens = tokenize_segment(segment);
        let stripped = strip_command_wrappers(&tokens);
        let Some(cmd_tok) = stripped.first() else {
            continue;
        };

        if is_inspection_command(cmd_tok) {
            for arg in &stripped[1..] {
                if arg.is_empty() {
                    continue;
                }
                if arg.starts_with('-') {
                    if let Some((_, rhs)) = arg.split_once('=')
                        && let Some(kind) = is_sensitive_path(Path::new(rhs))
                    {
                        return Some(kind);
                    }
                    continue;
                }
                let cleaned = arg.trim_start_matches('<');
                if !cleaned.is_empty()
                    && let Some(kind) = is_sensitive_path(Path::new(cleaned))
                {
                    return Some(kind);
                }
            }
        } else if is_inline_interpreter(cmd_tok) {
            for arg in &stripped[1..] {
                if arg.is_empty() {
                    continue;
                }
                if let Some(kind) = scan_inline_arg_for_sensitive_path(arg) {
                    return Some(kind);
                }
            }
        }
    }

    None
}

const PAT_PEM_KEY: &str =
    r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----";
const PAT_ANTHROPIC_KEY: &str = r"\bsk-ant-[A-Za-z0-9_-]{16,}";
const PAT_OPENAI_KEY: &str = r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}";
const PAT_GOOGLE_KEY: &str = r"\bAIza[0-9A-Za-z_-]{30,}";
const PAT_GITHUB_TOKEN: &str =
    r"\b(?:(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})";
const PAT_AWS_KEY: &str = r"\bAKIA[0-9A-Z]{16}";
const PAT_SLACK_TOKEN: &str = r"\bxox[baprs]-[A-Za-z0-9-]{10,}";
const PAT_STRIPE_KEY: &str = r"\b(?:sk|rk)_live_[A-Za-z0-9]{16,}";
const PAT_JWT: &str = r"\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b";
const PAT_DB_URI: &str =
    r"(?i)\b(postgres|postgresql|mysql|mongodb\+srv|mongodb|redis|amqp)://([^:\s/@]+):([^@\s/]+)@";
const PAT_ENV_SECRET: &str = r#"(?i)\b([A-Z0-9_]*(?:API_KEY|SECRET_KEY|ACCESS_TOKEN|AUTH_TOKEN|PRIVATE_KEY|PASSWORD|CLIENT_SECRET))["']?\s*[:=]\s*["']?([^\s"']{8,})["']?"#;

fn secret_regex_set() -> &'static RegexSet {
    static SET: OnceLock<RegexSet> = OnceLock::new();
    SET.get_or_init(|| {
        RegexSet::new([
            PAT_PEM_KEY,
            PAT_ANTHROPIC_KEY,
            PAT_OPENAI_KEY,
            PAT_GOOGLE_KEY,
            PAT_GITHUB_TOKEN,
            PAT_AWS_KEY,
            PAT_SLACK_TOKEN,
            PAT_STRIPE_KEY,
            PAT_JWT,
            PAT_DB_URI,
            PAT_ENV_SECRET,
        ])
        .unwrap()
    })
}

fn re_pem_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_PEM_KEY).unwrap())
}

fn re_anthropic_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_ANTHROPIC_KEY).unwrap())
}

fn re_openai_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_OPENAI_KEY).unwrap())
}

fn re_google_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_GOOGLE_KEY).unwrap())
}

fn re_github_token() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_GITHUB_TOKEN).unwrap())
}

fn re_aws_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_AWS_KEY).unwrap())
}

fn re_slack_token() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_SLACK_TOKEN).unwrap())
}

fn re_stripe_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_STRIPE_KEY).unwrap())
}

fn re_jwt() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_JWT).unwrap())
}

fn re_db_uri() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_DB_URI).unwrap())
}

fn re_env_secret() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(PAT_ENV_SECRET).unwrap())
}

fn is_placeholder_secret(val: &str) -> bool {
    let lower = val.to_ascii_lowercase();
    lower.contains("changeme")
        || lower.contains("your_")
        || lower.contains("example")
        || lower.contains("dummy")
        || lower.contains("placeholder")
        || lower.contains("xxxx")
        || val.contains('<')
        || val.contains("${")
        || val.contains("***")
        || lower.contains("[redacted")
}

fn re_dotted_code_ident() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)+$").unwrap())
}

fn looks_like_unquoted_code_expr(val: &str) -> bool {
    if val.ends_with(',')
        || val.ends_with(';')
        || val.ends_with(')')
        || val.ends_with('}')
        || val.ends_with(']')
    {
        return true;
    }
    if val.contains('(')
        || val.contains(')')
        || val.contains("::")
        || val.contains("=>")
        || val.contains("->")
        || val.contains('[')
        || val.contains(']')
        || val.contains('|')
    {
        return true;
    }
    if re_dotted_code_ident().is_match(val) {
        return true;
    }
    let lower = val.to_ascii_lowercase();
    [
        "process.env.",
        "std::env",
        "import.meta.",
        "os.environ",
        "os.getenv",
        "env.",
        "config.",
        "this.",
        "self.",
        "req.",
        "ctx.",
        "args.",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}

#[derive(Debug, Clone, Copy)]
struct RedactCandidate {
    start: usize,
    end: usize,
    priority: u8,
    kind: &'static str,
    replacement: &'static str,
}

/// Mask private keys, provider API tokens, JWTs, DB URI passwords, and generic secret values.
pub fn redact_secrets(input: &str) -> RedactionResult {
    let matches = secret_regex_set().matches(input);
    if !matches.matched_any() {
        return RedactionResult {
            text: input.to_string(),
            redacted_count: 0,
            kinds: Vec::new(),
        };
    }

    let mut candidates = Vec::new();

    let whole_match_rules: [(&Regex, u8, &'static str, &'static str); 9] = [
        (re_pem_key(), 0, "PEM_KEY", "[REDACTED:PEM_KEY]"),
        (
            re_anthropic_key(),
            1,
            "ANTHROPIC_KEY",
            "[REDACTED:ANTHROPIC_KEY]",
        ),
        (re_openai_key(), 2, "OPENAI_KEY", "[REDACTED:OPENAI_KEY]"),
        (re_google_key(), 3, "GOOGLE_KEY", "[REDACTED:GOOGLE_KEY]"),
        (
            re_github_token(),
            4,
            "GITHUB_TOKEN",
            "[REDACTED:GITHUB_TOKEN]",
        ),
        (re_aws_key(), 5, "AWS_KEY", "[REDACTED:AWS_KEY]"),
        (re_slack_token(), 6, "SLACK_TOKEN", "[REDACTED:SLACK_TOKEN]"),
        (re_stripe_key(), 7, "STRIPE_KEY", "[REDACTED:STRIPE_KEY]"),
        (re_jwt(), 8, "JWT", "[REDACTED:JWT]"),
    ];

    for (idx, (re, priority, kind, replacement)) in whole_match_rules.into_iter().enumerate() {
        if !matches.matched(idx) {
            continue;
        }
        for m in re.find_iter(input) {
            candidates.push(RedactCandidate {
                start: m.start(),
                end: m.end(),
                priority,
                kind,
                replacement,
            });
        }
    }

    if matches.matched(9) {
        for caps in re_db_uri().captures_iter(input) {
            if let Some(pwd) = caps.get(3) {
                candidates.push(RedactCandidate {
                    start: pwd.start(),
                    end: pwd.end(),
                    priority: 9,
                    kind: "DB_URI",
                    replacement: "[REDACTED:DB_URI]",
                });
            }
        }
    }

    if matches.matched(10) {
        for caps in re_env_secret().captures_iter(input) {
            if let Some(val_match) = caps.get(2) {
                let val = val_match.as_str();
                if is_placeholder_secret(val) {
                    continue;
                }
                let is_quoted = val_match.start() > 0
                    && matches!(input.as_bytes()[val_match.start() - 1], b'"' | b'\'');
                if !is_quoted && looks_like_unquoted_code_expr(val) {
                    continue;
                }
                candidates.push(RedactCandidate {
                    start: val_match.start(),
                    end: val_match.end(),
                    priority: 10,
                    kind: "ENV_SECRET",
                    replacement: "[REDACTED:ENV_SECRET]",
                });
            }
        }
    }

    candidates.sort_by_key(|c| (c.priority, c.start, Reverse(c.end - c.start)));

    let mut accepted: Vec<RedactCandidate> = Vec::new();
    for cand in candidates {
        let overlaps = accepted
            .iter()
            .any(|a| cand.start < a.end && a.start < cand.end);
        if !overlaps {
            accepted.push(cand);
        }
    }

    if accepted.is_empty() {
        return RedactionResult {
            text: input.to_string(),
            redacted_count: 0,
            kinds: Vec::new(),
        };
    }

    accepted.sort_by_key(|c| c.start);

    let mut text = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut kinds = Vec::new();
    let mut seen_kinds = HashSet::new();

    for cand in &accepted {
        text.push_str(&input[cursor..cand.start]);
        text.push_str(cand.replacement);
        cursor = cand.end;
        if seen_kinds.insert(cand.kind) {
            kinds.push(cand.kind.to_string());
        }
    }
    text.push_str(&input[cursor..]);

    RedactionResult {
        text,
        redacted_count: accepted.len(),
        kinds,
    }
}

fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "0" | "false" | "off" => Some(false),
        "1" | "true" | "on" => Some(true),
        _ => None,
    }
}

/// Check whether environment/secret protection is enabled (`CONTEXT_MODE_PROTECT_ENV` overrides store).
pub fn is_protect_env_enabled(store: &mut ContextModeStore) -> bool {
    if let Ok(env_val) = std::env::var("CONTEXT_MODE_PROTECT_ENV")
        && let Some(parsed) = parse_bool_flag(&env_val)
    {
        return parsed;
    }
    store
        .get_meta("protect_env")
        .as_deref()
        .and_then(parse_bool_flag)
        .unwrap_or(true)
}

/// Persist the `protect_env` toggle in `ContextModeStore` metadata and return `enabled`.
pub fn set_protect_env_enabled(store: &mut ContextModeStore, enabled: bool) -> bool {
    store.set_meta("protect_env", if enabled { "true" } else { "false" });
    enabled
}
