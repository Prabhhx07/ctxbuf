/// Splits a shell command line into individual simple-command segments across `;`, `\n`, `\r`,
/// `|`, `||`, and `&&`, ignoring delimiters inside `'...'` and `"..."` quotes.
pub fn split_shell_segments(raw_cmd: &str) -> Vec<&str> {
    split_shell_impl(raw_cmd, true)
}

/// Splits a shell command line into pipeline units across `;`, `\n`, `\r`, `||`, and `&&`
/// while preserving single `|` pipe chains within each returned pipeline slice.
pub fn split_shell_pipelines(raw_cmd: &str) -> Vec<&str> {
    split_shell_impl(raw_cmd, false)
}

fn split_shell_impl(raw_cmd: &str, split_single_pipe: bool) -> Vec<&str> {
    let mut segments = Vec::new();
    let bytes = raw_cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if q == b'"'
                && b == b'\\'
                && i + 1 < bytes.len()
                && matches!(bytes[i + 1], b'"' | b'\\')
            {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }

        match b {
            b'"' | b'\'' => {
                quote = Some(b);
                i += 1;
            }
            b';' | b'\n' | b'\r' => {
                segments.push(&raw_cmd[start..i]);
                i += 1;
                start = i;
            }
            b'|' => {
                let is_double = i + 1 < bytes.len() && bytes[i + 1] == b'|';
                if is_double || split_single_pipe {
                    segments.push(&raw_cmd[start..i]);
                    i += if is_double { 2 } else { 1 };
                    start = i;
                } else {
                    i += 1;
                }
            }
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                segments.push(&raw_cmd[start..i]);
                i += 2;
                start = i;
            }
            _ => i += 1,
        }
    }

    if start < raw_cmd.len() {
        segments.push(&raw_cmd[start..]);
    }
    segments
}

/// Tokenizes a single shell segment into arguments, handling `'...'`, `"..."`, and `\"` / `\\`.
pub fn tokenize_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars().peekable();

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if q == '"'
                && ch == '\\'
                && let Some(&next) = chars.peek()
                && (next == '"' || next == '\\')
            {
                current.push(next);
                chars.next();
                continue;
            }
            if ch == q {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }

        if ch.is_whitespace() {
            if in_token {
                tokens.push(std::mem::take(&mut current));
                in_token = false;
            }
            continue;
        }

        in_token = true;
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else {
            current.push(ch);
        }
    }

    if in_token {
        tokens.push(current);
    }

    tokens
}

/// Returns `true` when `tok` has the form `NAME=VALUE` where `NAME` is a valid env var name.
pub fn is_env_assignment_prefix(tok: &str) -> bool {
    let Some((lhs, _)) = tok.split_once('=') else {
        return false;
    };
    !lhs.is_empty() && lhs.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Strips leading env-var assignments and transparent command wrappers (`sudo`, `env`, `command`,
/// `nohup`, `rtk`, `rtk.exe`, `rtk proxy`, `&`).
pub fn strip_command_wrappers(tokens: &[String]) -> &[String] {
    let mut idx = 0usize;
    let mut after_rtk = false;
    while idx < tokens.len() {
        let tok = &tokens[idx];
        let lower = tok.to_ascii_lowercase();
        let stem = lower
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&lower)
            .strip_suffix(".exe")
            .unwrap_or(lower.rsplit(['/', '\\']).next().unwrap_or(&lower));

        if after_rtk && stem == "proxy" {
            idx += 1;
            after_rtk = false;
            continue;
        }
        after_rtk = false;

        if is_env_assignment_prefix(tok)
            || matches!(stem, "sudo" | "env" | "command" | "nohup" | "&")
        {
            idx += 1;
        } else if stem == "rtk" {
            idx += 1;
            after_rtk = true;
        } else {
            break;
        }
    }
    &tokens[idx..]
}

/// Returns the lowercase executable stem (`path/to/Foo.exe` -> `"foo"`).
pub fn command_stem(cmd_token: &str) -> String {
    let base = cmd_token
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(cmd_token)
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

/// Re-joins shell tokens into a command string, preserving spaces inside arguments via double quotes.
pub fn join_shell_tokens(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|tok| {
            if tok.is_empty() || tok.chars().any(char::is_whitespace) {
                let escaped = tok.replace('"', "\\\"");
                format!("\"{escaped}\"")
            } else {
                tok.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
