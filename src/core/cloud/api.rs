//! Calls to Clean Cloud's terminal API
//! (`clean-cloud/system-documents/TERMINAL_API.md` §4).
//!
//! Requests go through `curl`, like every other network call in cleen. The
//! whole request (address, headers, body) is handed to curl on stdin as a
//! config file, so the deploy token never shows up in a process list.

use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

/// Where Cloud answers when nothing else is set.
pub const DEFAULT_URL: &str = "https://deploy.cleanlanguage.dev";

/// Seconds an ordinary call may take.
pub const SHORT_TIMEOUT: u32 = 30;
/// Seconds a call that waits for an app to start may take (deploy, live).
pub const LONG_TIMEOUT: u32 = 600;

/// What a request sends.
pub enum Body<'a> {
    None,
    Json(&'a Value),
    /// `multipart/form-data`: files by path, then plain text fields.
    Form {
        files: Vec<(&'a str, &'a std::path::Path)>,
        fields: Vec<(&'a str, &'a str)>,
    },
}

/// Cloud's answer: the HTTP status and the JSON body (`Null` when empty or
/// not JSON).
#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
    /// How long the whole call took, in seconds.
    pub seconds: f64,
}

impl Answer {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The `error` code of an error answer, or `""`.
    pub fn error(&self) -> &str {
        self.body.get("error").and_then(Value::as_str).unwrap_or("")
    }

    /// The `message` of an error answer, for the person.
    pub fn message(&self) -> String {
        match self.body.get("message").and_then(Value::as_str) {
            Some(m) if !m.is_empty() => m.to_string(),
            _ => format!("Clean Cloud answered with status {}.", self.status),
        }
    }
}

/// The request never got an answer (no connection, curl missing, timeout).
#[derive(Debug)]
pub struct Unreachable {
    pub host: String,
}

impl std::fmt::Display for Unreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Couldn't reach {}. Check your connection and try again.",
            self.host
        )
    }
}

/// The host part of a base address, for messages: `deploy.cleanlanguage.dev`.
pub fn host_of(base: &str) -> String {
    let rest = base.split("://").nth(1).unwrap_or(base);
    rest.split('/').next().unwrap_or(rest).to_string()
}

/// Quote a value for a curl config file: double quotes, with `\` and `"`
/// escaped and line breaks written as escapes.
fn quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The curl config for one request. Kept separate so it can be tested
/// without the network.
fn curl_config(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: &Body<'_>,
    timeout: u32,
) -> String {
    let mut lines = vec![
        format!("url = {}", quote(url)),
        format!("request = {}", quote(method)),
        "silent".to_string(),
        format!("max-time = {timeout}"),
        "connect-timeout = 15".to_string(),
        format!(
            "header = {}",
            quote(&format!("User-Agent: cleen/{}", env!("CARGO_PKG_VERSION")))
        ),
        format!("header = {}", quote("Accept: application/json")),
        format!("write-out = {}", quote("\n%{http_code} %{time_total}")),
    ];
    if let Some(token) = token {
        lines.push(format!(
            "header = {}",
            quote(&format!("Authorization: Bearer {token}"))
        ));
    }
    match body {
        Body::None => {}
        Body::Json(value) => {
            lines.push(format!(
                "header = {}",
                quote("Content-Type: application/json")
            ));
            lines.push(format!("data-binary = {}", quote(&value.to_string())));
        }
        Body::Form { files, fields } => {
            for (name, path) in files {
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "file".to_string());
                let path_text = path.to_string_lossy().replace('"', "\\\"");
                lines.push(format!(
                    "form = {}",
                    quote(&format!(
                        "{name}=@\"{path_text}\";filename={file_name};type=application/gzip"
                    ))
                ));
            }
            for (name, value) in fields {
                lines.push(format!(
                    "form-string = {}",
                    quote(&format!("{name}={value}"))
                ));
            }
        }
    }
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

/// Split curl's output into the body and the `write-out` trailer.
fn split_output(raw: &str) -> Option<(String, u16, f64)> {
    let (body, trailer) = raw.rsplit_once('\n')?;
    let mut parts = trailer.split_whitespace();
    let status = parts.next()?.parse::<u16>().ok()?;
    let seconds = parts
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0);
    if status == 0 {
        return None;
    }
    Some((body.to_string(), status, seconds))
}

/// Make one request to `base` + `path`.
pub fn call(
    method: &str,
    base: &str,
    path: &str,
    token: Option<&str>,
    body: Body<'_>,
    timeout: u32,
) -> Result<Answer, Unreachable> {
    let unreachable = || Unreachable {
        host: host_of(base),
    };
    let url = format!("{}{}", base.trim_end_matches('/'), path);
    let config = curl_config(method, &url, token, &body, timeout);

    let mut child = Command::new("curl")
        .arg("--config")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unreachable())?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(config.as_bytes())
            .map_err(|_| unreachable())?;
    }
    let out = child.wait_with_output().map_err(|_| unreachable())?;
    let raw = String::from_utf8_lossy(&out.stdout);
    let (body, status, seconds) = split_output(&raw).ok_or_else(unreachable)?;
    let body = if body.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&body).unwrap_or(Value::Null)
    };
    Ok(Answer {
        status,
        body,
        seconds,
    })
}

/// Percent-encode a path segment or query value.
pub fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn token_goes_in_a_header_line_never_the_url() {
        let config = curl_config(
            "GET",
            "https://deploy.cleanlanguage.dev/v1/me",
            Some("clnd_abc"),
            &Body::None,
            30,
        );
        assert!(config.contains("header = \"Authorization: Bearer clnd_abc\"\n"));
        assert!(config.contains("url = \"https://deploy.cleanlanguage.dev/v1/me\"\n"));
    }

    #[test]
    fn json_bodies_are_quoted_for_the_config_file() {
        let body = json!({"client": "cleen \"x\" on mac"});
        let config = curl_config("POST", "https://x/v1/connect", None, &Body::Json(&body), 30);
        assert!(config.contains(r#"data-binary = "{\"client\":\"cleen \\\"x\\\" on mac\"}""#));
        assert!(config.contains("Content-Type: application/json"));
        assert!(!config.contains("Authorization"));
    }

    #[test]
    fn forms_send_the_bundle_as_a_file() {
        let path = std::path::Path::new("/tmp/a b/booking.tar.gz");
        let config = curl_config(
            "POST",
            "https://x/v1/projects/booking/deploys",
            Some("t"),
            &Body::Form {
                files: vec![("bundle", path)],
                fields: vec![("title", "First try")],
            },
            600,
        );
        assert!(config.contains(
            r#"form = "bundle=@\"/tmp/a b/booking.tar.gz\";filename=booking.tar.gz;type=application/gzip""#
        ));
        assert!(config.contains("form-string = \"title=First try\""));
    }

    #[test]
    fn output_splits_into_body_status_and_time() {
        assert_eq!(
            split_output("{\"a\":1}\n201 0.42"),
            Some(("{\"a\":1}".to_string(), 201, 0.42))
        );
        assert_eq!(split_output("\n204 0.1"), Some((String::new(), 204, 0.1)));
        assert_eq!(split_output("\n000 0.0"), None);
    }

    #[test]
    fn hosts_and_encoding() {
        assert_eq!(
            host_of("https://deploy.cleanlanguage.dev"),
            "deploy.cleanlanguage.dev"
        );
        assert_eq!(host_of("http://127.0.0.1:8080/"), "127.0.0.1:8080");
        assert_eq!(encode("booking"), "booking");
        assert_eq!(encode("a b/c"), "a%20b%2Fc");
    }
}
