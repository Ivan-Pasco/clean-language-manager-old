//! `cleen deploy`, `live`, `live --stop`, `status`, `logs`, `login`, `logout`:
//! from a working app to Clean Cloud.
//!
//! The API is `clean-cloud/system-documents/TERMINAL_API.md`; the words
//! follow the developer-journey screens 3a, 3d, 5a and 5b. Wording rules:
//! the free step first, the price before any charge, plain words, and the
//! next command on the last line.
//!
//! Every command takes `--json`: one JSON object on stdout and nothing
//! else. `--json` never waits for a person for long: when the person has to
//! act in the browser it answers with `waiting_for` and the command to run
//! next, so an AI helper can pass the link on. Exit codes: 0 done,
//! 1 failed, 2 waiting for the person.

use crate::core::cloud::api::{self, Answer, Body, LONG_TIMEOUT, SHORT_TIMEOUT};
use crate::core::cloud::bundle::{self, human_bytes, BuildError, Limits};
use crate::core::cloud::creds::{self, PendingConnect, PendingLive, Saved, Source};
use crate::utils::browser;
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Map, Value};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long `--json` keeps waiting for the person before it answers
/// `waiting_for` (below the two minutes AI helpers usually allow a command).
const JSON_WAIT: Duration = Duration::from_secs(100);
/// How long the go-live page may take in the terminal.
const LIVE_WAIT: Duration = Duration::from_secs(30 * 60);
/// Failed-start log lines shown in the terminal.
const SHOWN_LOG_LINES: usize = 12;

// ---------------------------------------------------------------- output

struct Out {
    json: bool,
    command: &'static str,
    color: bool,
}

impl Out {
    fn new(command: &'static str, json: bool) -> Out {
        let color =
            !json && std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
        Out {
            json,
            command,
            color,
        }
    }

    fn say(&self, line: impl AsRef<str>) {
        if !self.json {
            println!("{}", line.as_ref());
        }
    }

    fn paint(&self, code: &str, text: &str) -> String {
        if self.color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
    fn green(&self, t: &str) -> String {
        self.paint("32", t)
    }
    fn red(&self, t: &str) -> String {
        self.paint("31", t)
    }
    fn dim(&self, t: &str) -> String {
        self.paint("2", t)
    }
    fn bold(&self, t: &str) -> String {
        self.paint("1", t)
    }
    fn accent(&self, t: &str) -> String {
        self.paint("1;33", t)
    }
    fn tick(&self) -> String {
        self.green("✓")
    }
    fn cross(&self) -> String {
        self.red("✗")
    }

    fn emit(&self, mut fields: Map<String, Value>, head: Vec<(&str, Value)>) {
        // `next` is for an AI helper that runs it as it is: keep it in JSON.
        if let Some(Value::String(next)) = fields.get("next") {
            if next.starts_with("cleen ") && !next.contains("--json") {
                let with_json = format!("{next} --json");
                fields.insert("next".into(), json!(with_json));
            }
        }
        let mut obj = Map::new();
        for (k, v) in head {
            obj.insert(k.to_string(), v);
        }
        obj.insert("command".into(), json!(self.command));
        for (k, v) in std::mem::take(&mut fields) {
            obj.entry(k).or_insert(v);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&Value::Object(obj)).unwrap_or_default()
        );
    }

    /// Done. `next` is the command to run next (also in the JSON).
    fn ok(&self, fields: Value, next: Option<&str>) -> i32 {
        if self.json {
            let mut map = as_map(fields);
            map.insert("next".into(), next.map(Value::from).unwrap_or(Value::Null));
            self.emit(map, vec![("ok", json!(true))]);
        }
        0
    }

    /// Failed. The plain words were already printed by the caller.
    fn fail(&self, error: &str, message: &str, fields: Value, next: Option<&str>) -> i32 {
        if self.json {
            let mut map = as_map(fields);
            map.insert("next".into(), next.map(Value::from).unwrap_or(Value::Null));
            self.emit(
                map,
                vec![
                    ("ok", json!(false)),
                    ("error", json!(error)),
                    ("message", json!(message)),
                ],
            );
        }
        1
    }

    /// Waiting for the person in the browser.
    fn waiting(&self, what: &str, message: &str, fields: Value, next: &str) -> i32 {
        if self.json {
            let mut map = as_map(fields);
            map.insert("next".into(), json!(next));
            self.emit(
                map,
                vec![
                    ("ok", json!(false)),
                    ("waiting_for", json!(what)),
                    ("message", json!(message)),
                ],
            );
        }
        2
    }
}

fn as_map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

// ---------------------------------------------------------------- words

fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

/// `29 Dec`
fn day(t: DateTime<Utc>) -> String {
    t.with_timezone(&Local).format("%-d %b").to_string()
}

/// `just now`, `3 min ago`, `2 hours ago`, `yesterday`, `12 Dec`.
fn when(t: DateTime<Utc>) -> String {
    when_at(t, Utc::now())
}

fn when_at(t: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - t).num_seconds().max(0);
    let local_t = t.with_timezone(&Local).date_naive();
    let local_now = now.with_timezone(&Local).date_naive();
    if secs < 60 {
        "just now".into()
    } else if secs < 3600 {
        format!("{} min ago", secs / 60)
    } else if local_t == local_now {
        let h = secs / 3600;
        format!("{h} hour{} ago", if h == 1 { "" } else { "s" })
    } else if local_now.pred_opt() == Some(local_t) {
        "yesterday".into()
    } else {
        day(t)
    }
}

/// `the version you deployed 3 min ago` / `… on 12 Dec`.
fn deployed_phrase(t: Option<DateTime<Utc>>) -> String {
    match t {
        None => "the version you tested".into(),
        Some(t) => {
            let w = when(t);
            if w.ends_with("ago") || w == "just now" || w == "yesterday" {
                format!("the version you deployed {w}")
            } else {
                format!("the version you deployed on {w}")
            }
        }
    }
}

/// `$15`, `$4.50`
fn money(cents: i64) -> String {
    if cents % 100 == 0 {
        format!("${}", cents / 100)
    } else {
        format!("${}.{:02}", cents / 100, cents % 100)
    }
}

fn per(interval: &str) -> &str {
    if interval == "year" {
        "a year"
    } else {
        "a month"
    }
}

fn future(t: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    t.filter(|t| *t > Utc::now())
}

/// The price line `cleen live` shows before anything can be charged
/// (TERMINAL_API.md §4.9). `None` when billing is off.
fn price_line(price: &Value, checkout_needed: bool) -> Option<String> {
    if price.is_null() {
        return None;
    }
    if price.get("free").and_then(Value::as_bool) == Some(true) {
        return Some("Free for you (early access).".into());
    }
    let plan = price.get("plan").and_then(Value::as_str).unwrap_or("none");
    if plan == "studio" {
        return Some("Included in your Studio plan.".into());
    }
    let cents = price.get("cents").and_then(Value::as_i64).unwrap_or(0);
    let interval = per(price
        .get("interval")
        .and_then(Value::as_str)
        .unwrap_or("month"))
    .to_string();
    let free_days = price.get("free_days").and_then(Value::as_i64).unwrap_or(0);
    let free_until = future(price.get("free_until").and_then(parse_time));
    let base = match free_until {
        Some(until) if free_days > 0 => {
            format!(
                "Free until {}, then {} {interval}.",
                day(until),
                money(cents)
            )
        }
        _ => {
            let part = price
                .get("part_period_cents")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if part > 0 && !checkout_needed {
                format!(
                    "{} {interval}. Today: {} for the rest of this month.",
                    money(cents),
                    money(part)
                )
            } else {
                format!("{} {interval}.", money(cents))
            }
        }
    };
    if checkout_needed {
        let card = if free_until.is_some() && free_days > 0 {
            "You add a card on the next page; nothing is charged before then."
        } else {
            "You add a card on the next page."
        };
        Some(format!("{base} {card}"))
    } else {
        Some(base)
    }
}

/// The go-live hint after a deploy: `your own address, 14 days free`.
fn go_live_hint(price: &Value) -> String {
    if price.get("free").and_then(Value::as_bool) == Some(true) {
        return "your own address, free for you".into();
    }
    if price.get("plan").and_then(Value::as_str) == Some("studio") {
        return "your own address, in your Studio plan".into();
    }
    let free_days = price.get("free_days").and_then(Value::as_i64).unwrap_or(0);
    if free_days > 0 {
        return format!("your own address, {free_days} days free");
    }
    match price.get("cents").and_then(Value::as_i64) {
        Some(c) => format!(
            "your own address, {} {}",
            money(c),
            per(price
                .get("interval")
                .and_then(Value::as_str)
                .unwrap_or("month"))
        ),
        None => "your own address".into(),
    }
}

fn strip_scheme(address: &str) -> &str {
    address.split("://").nth(1).unwrap_or(address)
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// Remove terminal color codes (`ESC [ … m` and other CSI sequences) that
/// clean-server writes into its log lines.
pub fn plain_text(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn lines_of(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().map(plain_text))
                .collect()
        })
        .unwrap_or_default()
}

fn logs_of(v: &Value) -> Vec<String> {
    v.get("logs")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().map(plain_text))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------- project names

/// Cloud's rules: 3–32 of `a-z 0-9 -`, not starting or ending with `-`,
/// not ending in `-preview` (TERMINAL_API.md §1).
pub fn valid_project_name(name: &str) -> bool {
    (3..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.ends_with("-preview")
}

/// A project name from a folder name: `My Booking` → `my-booking`.
pub fn name_from_folder(folder: &str) -> String {
    let mut out = String::new();
    for c in folder.to_lowercase().chars() {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    let mut out = out.trim_end_matches('-').to_string();
    while out.ends_with("-preview") {
        out.truncate(out.len() - "-preview".len());
    }
    out.truncate(32);
    out.trim_end_matches('-').to_string()
}

fn project_name(out: &Out, app: Option<String>) -> Result<String, i32> {
    if let Some(name) = app {
        if valid_project_name(&name) {
            return Ok(name);
        }
        let m =
            "An app name is 3 to 32 lowercase letters, digits and dashes, not ending in -preview.";
        out.say(m);
        out.say(format!(
            "Try: cleen {} --app {}",
            out.command,
            name_from_folder(&name)
        ));
        return Err(out.fail("invalid_name", m, json!({}), None));
    }
    let folder = std::env::current_dir()
        .ok()
        .and_then(|d| d.file_name().map(|n| n.to_string_lossy().to_string()))
        .unwrap_or_default();
    let name = name_from_folder(&folder);
    if valid_project_name(&name) {
        return Ok(name);
    }
    let m = "This folder's name doesn't make an app name (3 to 32 lowercase letters, digits and dashes).";
    out.say(m);
    let next = format!("cleen {} --app my-app", out.command);
    out.say(format!("Name it: {next}"));
    Err(out.fail("invalid_name", m, json!({}), Some(&next)))
}

// ---------------------------------------------------------------- sessions

struct Session {
    base: String,
    token: String,
    source: Source,
}

impl Session {
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Body<'_>,
        timeout: u32,
    ) -> Result<Answer, api::Unreachable> {
        api::call(method, &self.base, path, Some(&self.token), body, timeout)
    }
    fn get(&self, path: &str) -> Result<Answer, api::Unreachable> {
        self.call("GET", path, Body::None, SHORT_TIMEOUT)
    }
}

fn unreachable(out: &Out, e: &api::Unreachable, next: &str) -> i32 {
    let m = e.to_string();
    out.say(&m);
    out.say(format!("Try again: {next}"));
    out.fail("unreachable", &m, json!({}), Some(next))
}

/// Cloud said 401: the token stopped working.
fn signed_out(out: &Out, session: &Session) -> i32 {
    match session.source {
        Source::Env => {
            let m = "Clean Cloud doesn't accept the key in CLEAN_CLOUD_TOKEN. Make a new one on Clean Cloud under Connections.";
            out.say(m);
            out.fail("unauthorized", m, json!({}), None)
        }
        Source::Saved => {
            creds::delete_saved();
            let m = "This computer's sign-in stopped working (it was signed out on Clean Cloud).";
            out.say(m);
            out.say("Sign in again: cleen login");
            out.fail("unauthorized", m, json!({}), Some("cleen login"))
        }
    }
}

/// The signed-in session, for commands that need one.
fn need_session(out: &Out) -> Result<Session, i32> {
    let base = creds::base_url();
    match creds::token(&base) {
        Some((token, source)) => Ok(Session {
            base,
            token,
            source,
        }),
        None => {
            let m = "You're not signed in to Clean Cloud on this computer.";
            out.say(m);
            out.say("Sign in: cleen login");
            Err(out.fail("signed_out", m, json!({}), Some("cleen login")))
        }
    }
}

/// An error answer the command has no special words for.
fn other_error(out: &Out, answer: &Answer, next: Option<&str>) -> i32 {
    let m = answer.message();
    out.say(&m);
    if let Some(n) = next {
        out.say(format!("Try again: {n}"));
    }
    let code = if answer.error().is_empty() {
        "unexpected"
    } else {
        answer.error()
    };
    out.fail(code, &m, json!({"status": answer.status}), next)
}

fn project_names(session: &Session) -> Vec<String> {
    session
        .get("/v1/projects")
        .ok()
        .filter(Answer::ok)
        .and_then(|a| a.body.get("projects").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|p| p.get("name").and_then(Value::as_str).map(str::to_string))
        .collect()
}

/// `404 not_found`: say which apps there are.
fn not_found(out: &Out, session: &Session, project: &str) -> i32 {
    let m = format!("There's no app called {project} on Clean Cloud.");
    out.say(&m);
    let names = project_names(session);
    let next = if let Some(first) = names.first() {
        out.say(format!("Your apps: {}", names.join(", ")));
        let next = format!("cleen {} --app {first}", out.command);
        out.say(format!("Pick one: {next}"));
        next
    } else {
        out.say("Put it on a free test address: cleen deploy");
        "cleen deploy".to_string()
    };
    out.fail(
        "not_found",
        &m,
        json!({"project": project, "projects": names}),
        Some(&next),
    )
}

fn get_project(out: &Out, session: &Session, project: &str) -> Result<Value, i32> {
    let path = format!("/v1/projects/{}", api::encode(project));
    match session.get(&path) {
        Err(e) => Err(unreachable(out, &e, &format!("cleen {}", out.command))),
        Ok(a) if a.ok() => Ok(a.body),
        Ok(a) if a.status == 401 => Err(signed_out(out, session)),
        Ok(a) if a.status == 404 => Err(not_found(out, session, project)),
        Ok(a) => Err(other_error(
            out,
            &a,
            Some(&format!("cleen {}", out.command)),
        )),
    }
}

// ---------------------------------------------------------------- signing in

enum Intro<'a> {
    FirstDeploy(&'a str),
    DeployAgain(&'a str),
    Login,
}

fn client_name() -> String {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| {
            std::process::Command::new("hostname")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "this computer".into());
    let mut name = format!("cleen {} on {host}", env!("CARGO_PKG_VERSION"));
    name.truncate(100);
    name
}

fn now_secs() -> i64 {
    Utc::now().timestamp()
}

/// The connect page: open it, show the code, wait for Connect
/// (TERMINAL_API.md §2, screen 3a). Returns the saved sign-in.
fn sign_in(out: &Out, base: &str, intro: Intro<'_>) -> Result<Saved, i32> {
    let rerun = "cleen login";
    let mut pending = creds::load_pending();
    let resumed = pending
        .connect
        .clone()
        .filter(|c| c.url == base && c.expires_at > now_secs() + 10);

    let connect = match resumed.clone() {
        Some(c) => c,
        None => {
            let answer = match api::call(
                "POST",
                base,
                "/v1/connect",
                None,
                Body::Json(&json!({"client": client_name()})),
                SHORT_TIMEOUT,
            ) {
                Ok(a) => a,
                Err(e) => return Err(unreachable(out, &e, rerun)),
            };
            if !answer.ok() {
                return Err(other_error(out, &answer, Some(rerun)));
            }
            let b = &answer.body;
            let c = PendingConnect {
                url: base.to_string(),
                code: s(b, "code").to_string(),
                poll_id: s(b, "poll_id").to_string(),
                page: s(b, "url").to_string(),
                expires_at: now_secs() + b.get("expires_in").and_then(Value::as_i64).unwrap_or(900),
                interval: b
                    .get("interval")
                    .and_then(Value::as_u64)
                    .unwrap_or(3)
                    .max(1),
            };
            pending.connect = Some(c.clone());
            creds::save_pending(&pending);
            c
        }
    };

    let host = api::host_of(base);
    match intro {
        Intro::FirstDeploy(project) => {
            out.say(format!(
                "{} {}",
                out.accent("Clean Cloud"),
                out.dim("· first time on this computer")
            ));
            out.say(format!(
                "Put {project} on a free test address. First, sign in or create"
            ));
            out.say("your free account. It only asks for your email, no card.");
        }
        Intro::DeployAgain(project) => {
            out.say(format!(
                "{} {}",
                out.accent("Clean Cloud"),
                out.dim("· sign in again")
            ));
            out.say(format!(
                "Put {project} on a free test address. First, sign in."
            ));
            out.say("It only asks for your email, no card.");
        }
        Intro::Login => {
            out.say(out.accent("Clean Cloud"));
            out.say("Sign in or create your free account. It only asks for your email, no card.");
        }
    }
    out.say("");

    // The browser opens for a new request, and again in the terminal when
    // picking up an earlier one (the page may have been closed).
    let opened = if resumed.is_none() || !out.json {
        browser::open_if_available(&connect.page)
    } else {
        false
    };
    if opened {
        out.say(format!("Opening {host}/connect in your browser …"));
        out.say(format!(
            "  Your code  {}  {}",
            out.bold(&connect.code),
            out.dim("check the page shows the same")
        ));
        out.say(format!(
            "  {}",
            out.dim(&format!("No browser here? Open {host}/connect anywhere."))
        ));
    } else {
        out.say("Open this page in any browser to sign in:");
        out.say(format!("  {}", connect.page));
        out.say(format!(
            "  Your code  {}  {}",
            out.bold(&connect.code),
            out.dim("check the page shows the same")
        ));
    }
    out.say("");

    let waiting_fields = json!({
        "url": connect.page,
        "code": connect.code,
        "expires_in": (connect.expires_at - now_secs()).max(0),
        "browser_opened": opened,
    });
    let waiting_message = "Open the link and sign in with your email (or press Connect if you're signed in to Clean Cloud already). Check the page shows the same code.";
    if out.json && resumed.is_none() {
        return Err(out.waiting("sign_in", waiting_message, waiting_fields, "cleen login"));
    }

    out.say("Waiting for you to confirm …");
    let started = Instant::now();
    let mut misses = 0;
    loop {
        if now_secs() >= connect.expires_at {
            return Err(connect_expired(out));
        }
        if out.json && started.elapsed() >= JSON_WAIT {
            return Err(out.waiting("sign_in", waiting_message, waiting_fields, "cleen login"));
        }
        std::thread::sleep(Duration::from_secs(connect.interval));
        let answer = match api::call(
            "POST",
            base,
            "/v1/connect/poll",
            None,
            Body::Json(&json!({"poll_id": connect.poll_id})),
            SHORT_TIMEOUT,
        ) {
            Ok(a) => {
                misses = 0;
                a
            }
            Err(e) => {
                misses += 1;
                if misses >= 5 {
                    return Err(unreachable(out, &e, rerun));
                }
                continue;
            }
        };
        match (answer.status, s(&answer.body, "status")) {
            (200, "waiting") => continue,
            (200, "connected") => {
                let saved = Saved {
                    url: base.to_string(),
                    email: s(&answer.body, "email").to_string(),
                    token: s(&answer.body, "token").to_string(),
                };
                let mut pending = creds::load_pending();
                pending.connect = None;
                pending.signed_in_before = true;
                creds::save_pending(&pending);
                if let Err(e) = creds::save(&saved) {
                    let m = format!("Signed in, but the sign-in couldn't be saved: {e}");
                    out.say(&m);
                    return Err(out.fail("not_saved", &m, json!({}), None));
                }
                out.say(format!(
                    "{} Signed in as {}. This computer stays signed in",
                    out.tick(),
                    saved.email
                ));
                out.say(format!(
                    "  {}. Test versions are free.",
                    out.dim("(cleen logout to stop)")
                ));
                out.say("  You only pay when an app goes live.");
                return Ok(saved);
            }
            (403, _) => {
                clear_connect();
                let m = "Someone pressed Not me on the page, so this computer isn't signed in.";
                out.say(m);
                out.say("Try again: cleen login");
                return Err(out.fail("denied", m, json!({}), Some("cleen login")));
            }
            (410, _) => return Err(connect_expired(out)),
            _ => {
                clear_connect();
                return Err(other_error(out, &answer, Some(rerun)));
            }
        }
    }
}

fn clear_connect() {
    let mut pending = creds::load_pending();
    pending.connect = None;
    creds::save_pending(&pending);
}

fn connect_expired(out: &Out) -> i32 {
    clear_connect();
    let m = "The sign-in page expired (it lasts 15 minutes). Nothing was connected.";
    out.say(m);
    out.say("Start again: cleen login");
    out.fail("expired", m, json!({}), Some("cleen login"))
}

// ---------------------------------------------------------------- cleen login / logout

pub fn login(json_out: bool) -> i32 {
    let out = Out::new("login", json_out);
    let base = creds::base_url();
    if let Some((token, source)) = creds::token(&base) {
        let session = Session {
            base: base.clone(),
            token,
            source,
        };
        match session.get("/v1/me") {
            Err(e) => return unreachable(&out, &e, "cleen login"),
            Ok(a) if a.ok() => {
                let used = a.body["test_versions"]["used"].as_i64().unwrap_or(0);
                let limit = a.body["test_versions"]["limit"].as_i64().unwrap_or(3);
                out.say(format!("Signed in as {}.", s(&a.body, "email")));
                out.say(format!(
                    "Test versions in use: {used} of {limit}. They're free."
                ));
                out.say(out.dim("Sign out: cleen logout"));
                return out.ok(
                    json!({"email": s(&a.body, "email"), "test_versions": a.body["test_versions"], "already": true}),
                    Some("cleen deploy"),
                );
            }
            Ok(a) if a.status == 401 => {
                if source == Source::Env {
                    return signed_out(&out, &session);
                }
                creds::delete_saved();
            }
            Ok(a) => return other_error(&out, &a, Some("cleen login")),
        }
    }

    let saved = match sign_in(&out, &base, Intro::Login) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let me = api::call(
        "GET",
        &base,
        "/v1/me",
        Some(&saved.token),
        Body::None,
        SHORT_TIMEOUT,
    )
    .ok()
    .filter(Answer::ok)
    .map(|a| a.body);
    out.say("");
    out.say(format!(
        "Put an app on a free test address: {}",
        out.bold("cleen deploy")
    ));
    out.ok(
        json!({
            "email": saved.email,
            "test_versions": me.as_ref().map(|m| m["test_versions"].clone()).unwrap_or(Value::Null),
            "already": false,
        }),
        Some("cleen deploy"),
    )
}

pub fn logout(json_out: bool) -> i32 {
    let out = Out::new("logout", json_out);
    let env_set = std::env::var(creds::TOKEN_ENV)
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false);
    let Some(saved) = creds::load_saved() else {
        out.say("This computer isn't signed in to Clean Cloud.");
        if env_set {
            out.say("This shell uses CLEAN_CLOUD_TOKEN. Unset it to stop using that key.");
        }
        return out.ok(json!({"signed_out": false, "env_token_set": env_set}), None);
    };
    let revoked = match api::call(
        "DELETE",
        &saved.url,
        "/v1/me/token",
        Some(&saved.token),
        Body::None,
        SHORT_TIMEOUT,
    ) {
        Ok(a) => a.ok() || a.status == 401,
        Err(_) => false,
    };
    creds::delete_saved();
    out.say(format!(
        "Signed out. This computer no longer has access to Clean Cloud as {}.",
        saved.email
    ));
    if !revoked {
        out.say(out.dim(&format!(
                "Couldn't reach {}, so its key still works there. Remove it on Clean Cloud under Connections.",
                api::host_of(&saved.url)
            )));
    }
    if env_set {
        out.say("This shell still sets CLEAN_CLOUD_TOKEN. Unset it to stop using that key.");
    }
    out.say(format!("Sign in again: {}", out.bold("cleen login")));
    out.ok(
        json!({"signed_out": true, "email": saved.email, "key_revoked": revoked, "env_token_set": env_set}),
        Some("cleen login"),
    )
}

// ---------------------------------------------------------------- cleen deploy

fn cleen_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".cleen")
}

fn local_server_version() -> Option<String> {
    let out = std::process::Command::new(cleen_dir().join("bin").join("clean-server"))
        .arg("--version")
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .last()
        .map(str::to_string)
}

fn version_key(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

/// The clean-server version the bundle names: the one installed here when
/// Cloud runs it too, else the newest Cloud runs (BUNDLE_FORMAT.md §4).
pub fn pick_server(servers: &[String], local: Option<&str>) -> Option<String> {
    if let Some(local) = local {
        if servers.iter().any(|s| s == local) {
            return Some(local.to_string());
        }
    }
    servers.iter().max_by_key(|v| version_key(v)).cloned()
}

pub fn deploy(app: Option<String>, json_out: bool) -> i32 {
    let out = Out::new("deploy", json_out);
    let project = match project_name(&out, app.clone()) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let rerun = match &app {
        Some(a) => format!("cleen deploy --app {a}"),
        None => "cleen deploy".to_string(),
    };
    let base = creds::base_url();

    // 1. Signed in? (screen 3a)
    let mut signed_in_now = false;
    let mut session = None;
    let mut again = false;
    if let Some((token, source)) = creds::token(&base) {
        let candidate = Session {
            base: base.clone(),
            token,
            source,
        };
        match candidate.get("/v1/me") {
            Err(e) => return unreachable(&out, &e, &rerun),
            Ok(a) if a.ok() => session = Some(candidate),
            Ok(a) if a.status == 401 => {
                if source == Source::Env {
                    return signed_out(&out, &candidate);
                }
                creds::delete_saved();
                again = true;
            }
            Ok(a) => return other_error(&out, &a, Some(&rerun)),
        }
    }
    let session = match session {
        Some(s) => s,
        None => {
            let intro = if again || creds::load_pending().signed_in_before {
                Intro::DeployAgain(&project)
            } else {
                Intro::FirstDeploy(&project)
            };
            match sign_in(&out, &base, intro) {
                Ok(saved) => {
                    signed_in_now = true;
                    out.say("");
                    Session {
                        base: base.clone(),
                        token: saved.token,
                        source: Source::Saved,
                    }
                }
                Err(code) => return code,
            }
        }
    };

    // 2. What Cloud runs.
    let toolchain = match api::call(
        "GET",
        &base,
        "/v1/toolchain",
        None,
        Body::None,
        SHORT_TIMEOUT,
    ) {
        Err(e) => return unreachable(&out, &e, &rerun),
        Ok(a) if a.ok() => a.body,
        Ok(a) => return other_error(&out, &a, Some(&rerun)),
    };
    let servers: Vec<String> = toolchain
        .get("servers")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let Some(server_version) = pick_server(&servers, local_server_version().as_deref()) else {
        let m = "Clean Cloud has no server to run apps on right now.";
        out.say(m);
        out.say(format!("Try again later: {rerun}"));
        return out.fail("no_server", m, json!({}), Some(&rerun));
    };

    // 3. Build and pack (BUNDLE_FORMAT.md).
    out.say(format!("Building {project} …"));
    let project_dir = std::env::current_dir().unwrap_or_default();
    let built = match bundle::build(bundle::Inputs {
        project_dir: &project_dir,
        app_name: &project,
        compiler: &cleen_dir().join("bin").join("cln"),
        plugins_dir: &cleen_dir().join("plugins"),
        server_version: &server_version,
        limits: Limits::from_json(toolchain.get("limits").unwrap_or(&Value::Null)),
        json_diagnostics: json_out,
    }) {
        Ok(b) => b,
        Err(e) => return build_failed(&out, &e, &rerun),
    };
    let db_note = if built.needs_database {
        " · uses a database"
    } else {
        ""
    };
    out.say(format!(
        "  {} Built      {}",
        out.tick(),
        out.dim(&format!(
            "server.wasm · {}{db_note}",
            human_bytes(built.wasm_bytes)
        ))
    ));

    // 4. Upload to the test version; Cloud waits until it answers (§4.8).
    let path = format!("/v1/projects/{}/deploys", api::encode(&project));
    let answer = match session.call(
        "POST",
        &path,
        Body::Form {
            files: vec![("bundle", built.path.as_path())],
            fields: vec![],
        },
        LONG_TIMEOUT,
    ) {
        Ok(a) => a,
        Err(e) => return unreachable(&out, &e, &rerun),
    };
    let bundle_json = json!({
        "bytes": built.bytes,
        "files": built.files,
        "compiler": built.compiler_version,
        "server": built.server_version,
        "plugins": built.plugins,
        "needs_database": built.needs_database,
    });

    if answer.ok() {
        let b = &answer.body;
        let secs = answer.seconds.round().max(1.0) as u64;
        out.say(format!(
            "  {} Uploaded   {}",
            out.tick(),
            out.dim(&human_bytes(built.bytes))
        ));
        out.say(format!(
            "  {} Started    {}",
            out.tick(),
            out.dim(&format!("healthy in {secs} s"))
        ));
        let address = s(b, "test_address");
        let sleeps = b
            .get("sleeps_after_minutes")
            .and_then(Value::as_i64)
            .unwrap_or(30);
        let cap = b
            .get("visitor_cap_per_day")
            .and_then(Value::as_i64)
            .unwrap_or(100);
        out.say("");
        out.say(out.bold("Your test version is up:"));
        out.say(format!("  {}", out.bold(address)));
        out.say("");
        if built.needs_database {
            out.say("  Free. It has its own database, so try anything.");
        } else {
            out.say("  Free.");
        }
        out.say("  Anyone with the link can open it.");
        out.say(format!(
            "  {}",
            out.dim(&format!(
                "Sleeps after {sleeps} quiet minutes, wakes on the next visit."
            ))
        ));
        out.say(format!(
            "  {}",
            out.dim(&format!("Up to {cap} visitors a day."))
        ));

        // The paid step, named with its price next to the free one.
        let dry = session
            .get(&format!("/v1/projects/{}/live", api::encode(&project)))
            .ok()
            .filter(Answer::ok)
            .map(|a| a.body);
        let price = dry
            .as_ref()
            .map(|d| d["price"].clone())
            .unwrap_or(Value::Null);
        let is_live = dry
            .as_ref()
            .and_then(|d| d["live"].as_bool())
            .unwrap_or(false);
        let deploy_again = match &app {
            Some(a) => format!("cleen deploy --app {a}"),
            None => "cleen deploy".into(),
        };
        let live_cmd = match &app {
            Some(a) => format!("cleen live --app {a}"),
            None => "cleen live".into(),
        };
        out.say("");
        out.say(out.accent("Next"));
        out.say(format!(
            "  Changed something?       {}",
            out.bold(&deploy_again)
        ));
        if is_live {
            out.say(format!(
                "  Send it to visitors?     {}  {}",
                out.bold(&live_cmd),
                out.dim("your live app keeps running until the new one answers")
            ));
        } else {
            out.say(format!(
                "  Ready for real visitors? {}  {}",
                out.bold(&live_cmd),
                out.dim(&go_live_hint(&price))
            ));
        }
        return out.ok(
            json!({
                "project": project,
                "deploy_id": b["deploy_id"],
                "test_address": address,
                "sleeps_after_minutes": sleeps,
                "visitor_cap_per_day": cap,
                "seconds": secs,
                "signed_in": {"email": creds::load_saved().map(|s| s.email), "just_now": signed_in_now},
                "bundle": bundle_json,
                "live": is_live,
                "go_live_price": price,
            }),
            Some(&live_cmd),
        );
    }

    let b = &answer.body;
    match (answer.status, answer.error()) {
        (422, "start_failed") => {
            out.say(format!(
                "  {} Uploaded   {}",
                out.tick(),
                out.dim(&human_bytes(built.bytes))
            ));
            out.say(format!(
                "  {} Didn't start  {}",
                out.cross(),
                out.dim(&answer.message())
            ));
            out.say("");
            let previous = b
                .get("previous_runs")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let test_address = session
                .get(&format!("/v1/projects/{}", api::encode(&project)))
                .ok()
                .filter(Answer::ok)
                .map(|a| a.body["test"]["address"].as_str().unwrap_or("").to_string())
                .unwrap_or_default();
            if previous {
                out.say(out.green(&out.bold("Your earlier test version is still running.")));
                if !test_address.is_empty() {
                    out.say(format!("  {test_address}"));
                }
            } else {
                out.say("Nothing runs at the test address yet.");
            }
            print_logs(&out, &logs_of(b));
            out.say(format!("Fix it, then run {} again.", out.bold(&rerun)));
            out.say(out.dim("Whole log: cleen logs"));
            out.fail(
                "start_failed",
                &answer.message(),
                json!({
                    "project": project,
                    "deploy_id": b["deploy_id"],
                    "previous_runs": previous,
                    "test_address": test_address,
                    "logs": logs_of(b),
                    "bundle": bundle_json,
                }),
                Some(&rerun),
            )
        }
        (403, "test_limit") => {
            let m = answer.message();
            out.say(format!("  {} {m}", out.cross()));
            let names = project_names(&session);
            let next = names
                .first()
                .map(|n| format!("cleen deploy --app {n}"))
                .unwrap_or_else(|| "cleen status".into());
            if !names.is_empty() {
                out.say(format!("Your test versions: {}", names.join(", ")));
                out.say(format!("Update one of them instead: {}", out.bold(&next)));
            }
            out.fail(
                "test_limit",
                &m,
                json!({"project": project, "projects": names}),
                Some(&next),
            )
        }
        (409, "name_taken") | (400, "invalid_name") => {
            let m = answer.message();
            out.say(format!("  {} {m}", out.cross()));
            out.say(format!(
                "Pick another name: {}",
                out.bold("cleen deploy --app <name>")
            ));
            out.fail(
                answer.error(),
                &m,
                json!({"project": project}),
                Some("cleen deploy --app <name>"),
            )
        }
        (401, _) => signed_out(&out, &session),
        (413, _) | (400, _) if answer.error().starts_with("bundle_") => {
            let m = answer.message();
            out.say(format!(
                "  {} Clean Cloud didn't take the bundle: {m}",
                out.cross()
            ));
            out.say("This is a problem in cleen, not in your app. Please report it:");
            out.say("  https://github.com/Ivan-Pasco/clean-language-manager-old/issues");
            out.fail(
                answer.error(),
                &m,
                json!({"project": project, "bundle": bundle_json}),
                None,
            )
        }
        _ => other_error(&out, &answer, Some(&rerun)),
    }
}

fn build_failed(out: &Out, e: &BuildError, rerun: &str) -> i32 {
    match e {
        BuildError::NoEntry => {
            let m = format!("There's no {} in this folder.", bundle::ENTRY);
            out.say(&m);
            out.say(format!(
                "Run {} in your app's folder.",
                out.bold("cleen deploy")
            ));
            out.fail("no_app", &m, json!({}), None)
        }
        BuildError::Compile {
            output,
            diagnostics,
        } => {
            out.say(format!(
                "  {} The app has errors, so it can't go up yet:",
                out.cross()
            ));
            out.say("");
            // The compiler's first line names the temporary output file.
            for line in output.lines().filter(|l| !l.starts_with("Compiling ")) {
                out.say(format!("  {line}"));
            }
            out.say("");
            out.say(format!("Fix them, then run {} again.", out.bold(rerun)));
            out.fail(
                "build_failed",
                "The app has errors, so it can't go up yet.",
                json!({"diagnostics": diagnostics, "compiler_output": output}),
                Some(rerun),
            )
        }
        BuildError::NoCompiler(_) => {
            let m = e.to_string();
            out.say(&m);
            out.fail("no_compiler", &m, json!({}), Some("cleen install latest"))
        }
        BuildError::TooLarge(m) => {
            out.say(format!("  {} {m}", out.cross()));
            out.say(format!(
                "Make public/ smaller, then run {} again.",
                out.bold(rerun)
            ));
            out.fail("bundle_too_large", m, json!({}), Some(rerun))
        }
        BuildError::Other(m) => {
            out.say(format!("  {} {m}", out.cross()));
            out.fail("build_failed", m, json!({}), Some(rerun))
        }
    }
}

fn print_logs(out: &Out, logs: &[String]) {
    out.say("");
    if logs.is_empty() {
        out.say(out.dim("The app wrote nothing before it stopped."));
        out.say("");
        return;
    }
    out.say("What the app said last:");
    let start = logs.len().saturating_sub(SHOWN_LOG_LINES);
    for line in &logs[start..] {
        out.say(format!("  {}", out.dim(line)));
    }
    out.say("");
}

// ---------------------------------------------------------------- cleen live

pub fn live(app: Option<String>, stop: bool, json_out: bool) -> i32 {
    if stop {
        return live_stop(app, json_out);
    }
    let out = Out::new("live", json_out);
    let project = match project_name(&out, app.clone()) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let suffix = app
        .as_ref()
        .map(|a| format!(" --app {a}"))
        .unwrap_or_default();
    let rerun = format!("cleen live{suffix}");
    let session = match need_session(&out) {
        Ok(s) => s,
        Err(code) => return code,
    };

    let status = match get_project(&out, &session, &project) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let test_deployed_at = parse_time(&status["test"]["updated_at"]);
    let was_live = status["live"]["state"]
        .as_str()
        .is_some_and(|s| s != "none");

    // A go-live page this command opened earlier and the person hasn't
    // finished: pick it up instead of starting over.
    let mut pending = creds::load_pending();
    if let Some(p) = pending
        .live
        .get(&project)
        .cloned()
        .filter(|p| p.url == session.base)
    {
        match session.get(&format!("/v1/live-requests/{}", api::encode(&p.request_id))) {
            Ok(a) if a.ok() && matches!(s(&a.body, "status"), "waiting" | "starting") => {
                out.say(format!("Sending the tested version of {project} live …"));
                if let Some(line) = price_line(&p.price, true) {
                    out.say(format!("  {line}"));
                }
                return wait_for_go_live(&out, &session, &project, &p, &status, false, &rerun);
            }
            Ok(a) if a.ok() && s(&a.body, "status") == "live" => {
                pending.live.remove(&project);
                creds::save_pending(&pending);
                out.say(format!("Sending the tested version of {project} live …"));
                return went_live(
                    &out,
                    &project,
                    &a.body,
                    p.first_time,
                    &p.price,
                    &status,
                    test_deployed_at,
                    &suffix,
                );
            }
            _ => {
                pending.live.remove(&project);
                creds::save_pending(&pending);
            }
        }
    }

    // The dry run: price and whether a card is needed (§4.9).
    let dry = match session.get(&format!("/v1/projects/{}/live", api::encode(&project))) {
        Err(e) => return unreachable(&out, &e, &rerun),
        Ok(a) if a.ok() => a.body,
        Ok(a) if a.status == 401 => return signed_out(&out, &session),
        Ok(a) if a.status == 404 => return not_found(&out, &session, &project),
        Ok(a) => return other_error(&out, &a, Some(&rerun)),
    };
    let checkout_needed = dry["checkout_needed"].as_bool().unwrap_or(false);
    out.say(format!("Sending the tested version of {project} live …"));
    if !dry["live"].as_bool().unwrap_or(false) || checkout_needed {
        if let Some(line) = price_line(&dry["price"], checkout_needed) {
            out.say(format!("  {line}"));
        }
    }

    let answer = match session.call(
        "POST",
        &format!("/v1/projects/{}/live", api::encode(&project)),
        Body::Json(&json!({})),
        LONG_TIMEOUT,
    ) {
        Ok(a) => a,
        Err(e) => return unreachable(&out, &e, &rerun),
    };
    let b = &answer.body;
    match (answer.status, answer.error()) {
        (200, _) => went_live(
            &out,
            &project,
            b,
            b["first_time"].as_bool().unwrap_or(!was_live),
            &b["price"],
            &status,
            test_deployed_at,
            &suffix,
        ),
        (402, "checkout_needed") => {
            let p = PendingLive {
                first_time: !was_live,
                url: session.base.clone(),
                request_id: s(b, "request_id").to_string(),
                go_live_url: s(b, "go_live_url").to_string(),
                price: b["price"].clone(),
            };
            let mut pending = creds::load_pending();
            pending.live.insert(project.clone(), p.clone());
            creds::save_pending(&pending);
            wait_for_go_live(&out, &session, &project, &p, &status, true, &rerun)
        }
        (422, "start_failed") => live_failed(
            &out,
            &project,
            &answer.message(),
            &logs_of(b),
            s(b, "visitors_see"),
            &b["deploy_id"],
            &status,
            test_deployed_at,
            &suffix,
        ),
        (409, "nothing_to_promote") => {
            let m = answer.message();
            out.say(format!("  {} {m}", out.cross()));
            let next = format!("cleen deploy{suffix}");
            out.say(format!(
                "Put a working version on the test address first: {}",
                out.bold(&next)
            ));
            out.fail(
                "nothing_to_promote",
                &m,
                json!({"project": project}),
                Some(&next),
            )
        }
        (402, "needs_plan") => {
            let m = answer.message();
            out.say(format!("  {} {m}", out.cross()));
            let url = s(b, "account_url");
            if !url.is_empty() {
                out.say(format!("  {url}"));
            }
            out.say(format!("Then run {} again.", out.bold(&rerun)));
            out.fail(
                "needs_plan",
                &m,
                json!({"project": project, "account_url": url}),
                Some(&rerun),
            )
        }
        (503, _) => {
            let m = answer.message();
            out.say(format!("  {} {m}", out.cross()));
            out.say(format!(
                "Nothing changed. Try again in a minute: {}",
                out.bold(&rerun)
            ));
            out.fail("unavailable", &m, json!({"project": project}), Some(&rerun))
        }
        (401, _) => signed_out(&out, &session),
        (404, _) => not_found(&out, &session, &project),
        _ => other_error(&out, &answer, Some(&rerun)),
    }
}

/// The go-live page (screen 4a): open it, then follow the request until
/// it is live, failed or cancelled (§4.10, §4.11).
fn wait_for_go_live(
    out: &Out,
    session: &Session,
    project: &str,
    p: &PendingLive,
    status: &Value,
    new_request: bool,
    rerun: &str,
) -> i32 {
    let test_deployed_at = parse_time(&status["test"]["updated_at"]);
    let suffix = rerun.strip_prefix("cleen live").unwrap_or("").to_string();
    let opened = if new_request || !out.json {
        browser::open_if_available(&p.go_live_url)
    } else {
        false
    };
    out.say("");
    if opened {
        out.say("Opening the go-live page in your browser …");
        out.say(format!(
            "  {}",
            out.dim(&format!("No browser here? Open {}", p.go_live_url))
        ));
    } else {
        out.say("Open the go-live page to add a card and go live:");
        out.say(format!("  {}", p.go_live_url));
    }
    out.say("");

    let fields = json!({
        "project": project,
        "go_live_url": p.go_live_url,
        "request_id": p.request_id,
        "price": p.price,
        "browser_opened": opened,
    });
    let message =
        "Going live needs a card first. Open the go-live page, add it, and press Continue.";
    let json_next = rerun.to_string();
    if out.json && new_request {
        return out.waiting("go_live_page", message, fields, &json_next);
    }

    out.say("Waiting for you to finish there …");
    let started = Instant::now();
    let limit = if out.json { JSON_WAIT } else { LIVE_WAIT };
    let mut said_starting = false;
    let mut misses = 0;
    loop {
        if started.elapsed() >= limit {
            if out.json {
                return out.waiting("go_live_page", message, fields, &json_next);
            }
            let m = "Still waiting for the go-live page.";
            out.say(m);
            out.say(format!(
                "Finish there, then check: {}",
                out.bold(&format!("cleen status{suffix}"))
            ));
            return out.waiting("go_live_page", m, fields, &format!("cleen status{suffix}"));
        }
        std::thread::sleep(Duration::from_secs(3));
        let a = match session.get(&format!("/v1/live-requests/{}", api::encode(&p.request_id))) {
            Ok(a) => {
                misses = 0;
                a
            }
            Err(e) => {
                misses += 1;
                if misses >= 5 {
                    return unreachable(out, &e, rerun);
                }
                continue;
            }
        };
        if !a.ok() {
            forget_live(project);
            return other_error(out, &a, Some(rerun));
        }
        match s(&a.body, "status") {
            "waiting" => continue,
            "starting" => {
                if !said_starting {
                    out.say(format!("  {} Card added. Starting {project} …", out.tick()));
                    said_starting = true;
                }
            }
            "live" => {
                forget_live(project);
                return went_live(
                    out,
                    project,
                    &a.body,
                    p.first_time,
                    &p.price,
                    status,
                    test_deployed_at,
                    &suffix,
                );
            }
            "failed" => {
                forget_live(project);
                return live_failed(
                    out,
                    project,
                    s(&a.body, "message"),
                    &logs_of(&a.body),
                    s(&a.body, "visitors_see"),
                    &Value::Null,
                    status,
                    test_deployed_at,
                    &suffix,
                );
            }
            "cancelled" => {
                forget_live(project);
                let m = "Not now: nothing changed, and nothing is charged.";
                out.say(m);
                out.say(format!("Whenever you're ready: {}", out.bold(rerun)));
                return out.fail("cancelled", m, json!({"project": project}), Some(rerun));
            }
            _ => continue,
        }
    }
}

fn forget_live(project: &str) {
    let mut pending = creds::load_pending();
    if pending.live.remove(project).is_some() {
        creds::save_pending(&pending);
    }
}

#[allow(clippy::too_many_arguments)]
fn went_live(
    out: &Out,
    project: &str,
    body: &Value,
    first_time: bool,
    price: &Value,
    status: &Value,
    test_deployed_at: Option<DateTime<Utc>>,
    suffix: &str,
) -> i32 {
    let address = body["address"]
        .as_str()
        .or_else(|| status["live"]["address"].as_str())
        .unwrap_or("");
    out.say(format!(
        "  {} Copied   {}",
        out.tick(),
        out.dim(&deployed_phrase(test_deployed_at))
    ));
    out.say(format!("  {} Started", out.tick()));
    out.say("");
    out.say(out.bold(&format!("{project} is live:")));
    out.say(format!("  {}", out.bold(address)));
    out.say("");
    if first_time {
        if let Some(line) = price_line(price, false) {
            out.say(format!("  {line}"));
        }
        let manage = status["manage_url"].as_str().unwrap_or("");
        if !manage.is_empty() {
            out.say(format!(
                "  {}",
                out.dim(&format!("Add your own domain: {manage}"))
            ));
        }
    } else {
        out.say("  Visitors see the new version now.");
    }
    out.say("");
    let deploy = format!("cleen deploy{suffix}");
    let live = format!("cleen live{suffix}");
    out.say(out.accent("Next"));
    out.say(format!(
        "  Stop it:           {}",
        out.bold(&format!("cleen live --stop{suffix}"))
    ));
    out.say(format!(
        "  Changed something? {}, then {}",
        out.bold(&deploy),
        out.bold(&live)
    ));
    out.ok(
        json!({
            "project": project,
            "status": "live",
            "address": address,
            "first_time": first_time,
            "deploy_id": body.get("deploy_id").cloned().unwrap_or(Value::Null),
            "price": price,
            "manage_url": status["manage_url"],
        }),
        Some(&deploy),
    )
}

/// Screen 5a: say first that visitors are fine, then the app's last
/// lines, then how to fix it.
#[allow(clippy::too_many_arguments)]
fn live_failed(
    out: &Out,
    project: &str,
    message: &str,
    logs: &[String],
    visitors_see: &str,
    deploy_id: &Value,
    status: &Value,
    test_deployed_at: Option<DateTime<Utc>>,
    suffix: &str,
) -> i32 {
    let live = &status["live"];
    let address = live["address"].as_str().unwrap_or("");
    out.say(format!(
        "  {} Copied        {}",
        out.tick(),
        out.dim(&deployed_phrase(test_deployed_at))
    ));
    out.say(format!(
        "  {} Didn't start  {}",
        out.cross(),
        out.dim(message)
    ));
    out.say("");
    if visitors_see == "previous_version" {
        let from = parse_time(&live["updated_at"])
            .map(|t| match when(t).as_str() {
                w if w.ends_with("ago") || w == "just now" => format!("from {w}"),
                "yesterday" => "from yesterday".into(),
                w => format!("from {w}"),
            })
            .unwrap_or_else(|| "they saw before".into());
        out.say(out.green(&out.bold(&format!("Visitors still see the version {from}."))));
        let answering = match live["answering"].as_bool() {
            Some(true) => out.green("answering"),
            Some(false) => out.red("not answering"),
            None => String::new(),
        };
        out.say(format!("  {address}  {answering}").trim_end());
    } else {
        out.say(out.green(&out.bold(&format!(
            "Nothing changed for visitors: {project} wasn't live yet."
        ))));
    }
    print_logs(out, logs);
    let deploy = format!("cleen deploy{suffix}");
    let live_cmd = format!("cleen live{suffix}");
    out.say(format!(
        "Fix it, try it with {}, then run {} again.",
        out.bold(&deploy),
        out.bold(&live_cmd)
    ));
    out.say(out.dim(&format!("Whole log: cleen logs --live{suffix}")));
    out.fail(
        "start_failed",
        message,
        json!({
            "project": project,
            "deploy_id": deploy_id,
            "visitors_see": visitors_see,
            "live_address": address,
            "live_answering": live["answering"],
            "logs": logs,
        }),
        Some(&deploy),
    )
}

fn live_stop(app: Option<String>, json_out: bool) -> i32 {
    let out = Out::new("live --stop", json_out);
    let project = match project_name(&out, app.clone()) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let suffix = app
        .as_ref()
        .map(|a| format!(" --app {a}"))
        .unwrap_or_default();
    let session = match need_session(&out) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let status = match get_project(&out, &session, &project) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let answer = match session.call(
        "POST",
        &format!("/v1/projects/{}/live/stop", api::encode(&project)),
        Body::Json(&json!({})),
        LONG_TIMEOUT,
    ) {
        Ok(a) => a,
        Err(e) => return unreachable(&out, &e, &format!("cleen live --stop{suffix}")),
    };
    let live_cmd = format!("cleen live{suffix}");
    match (answer.status, answer.error()) {
        (200, _) => {
            let test_address = s(&answer.body, "test_address");
            let free = future(parse_time(&status["bill"]["free_until"])).is_some();
            out.say(format!(
                "{project}'s live app is offline. Visitors see \"This app is paused\"."
            ));
            out.say(format!("The test version stays: {test_address}"));
            if free {
                out.say("You're inside the free days, so nothing is charged.");
            }
            out.say(format!("Back online any time: {}", out.bold(&live_cmd)));
            out.ok(
                json!({"project": project, "status": "offline", "test_address": test_address, "inside_free_days": free}),
                Some(&live_cmd),
            )
        }
        (409, "not_live") => {
            let m = format!("{project} isn't live, so there's nothing to stop.");
            out.say(&m);
            out.say(format!(
                "Its test version: {}",
                status["test"]["address"].as_str().unwrap_or("")
            ));
            out.fail(
                "not_live",
                &m,
                json!({"project": project}),
                Some(&format!("cleen status{suffix}")),
            )
        }
        (401, _) => signed_out(&out, &session),
        (404, _) => not_found(&out, &session, &project),
        _ => other_error(&out, &answer, Some(&format!("cleen live --stop{suffix}"))),
    }
}

// ---------------------------------------------------------------- cleen status

pub fn status(app: Option<String>, json_out: bool) -> i32 {
    let out = Out::new("status", json_out);
    let project = match project_name(&out, app.clone()) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let suffix = app
        .as_ref()
        .map(|a| format!(" --app {a}"))
        .unwrap_or_default();
    let session = match need_session(&out) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let v = match get_project(&out, &session, &project) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let test = &v["test"];
    let live = &v["live"];
    let live_state = live["state"].as_str().unwrap_or("none");
    let test_state = test["state"].as_str().unwrap_or("none");

    let answering = |a: &Value| match a["answering"].as_bool() {
        Some(true) => out.green("answering"),
        Some(false) => out.red("not answering"),
        None => String::new(),
    };
    let live_text = match live_state {
        "online" => answering(live),
        "not_responding" => out.red("not answering for 5 minutes"),
        "offline" => out.dim("offline (stopped)"),
        _ => out.dim("not live yet"),
    };
    let test_text = match test_state {
        "awake" => answering(test),
        "asleep" => out.dim("asleep, wakes on the next visit"),
        "capped" => out.dim("100 visitors today, back tomorrow"),
        "paused" => out.dim("paused, the next cleen deploy wakes it"),
        _ => out.dim("not deployed yet"),
    };
    let live_addr = if live_state == "none" {
        ""
    } else {
        strip_scheme(live["address"].as_str().unwrap_or(""))
    };
    let test_addr = if test_state == "none" {
        ""
    } else {
        strip_scheme(test["address"].as_str().unwrap_or(""))
    };
    let width = live_addr.len().max(test_addr.len());
    let row = |label: &str, addr: &str, text: &str| {
        if addr.is_empty() {
            format!("  {label:<7} {text}")
        } else {
            format!("  {label:<7} {addr:<width$}  {text}")
        }
    };

    out.say(out.bold(&project));
    out.say(row("Live", live_addr, &live_text));
    out.say(row("Test", test_addr, &test_text));

    let live_visits = live["visitors_this_week"].as_i64().unwrap_or(0);
    let test_visits = test["visitors_this_week"].as_i64().unwrap_or(0);
    let visits = if live_state != "none" {
        if test_visits > 0 {
            format!(
                "{live_visits} this week {} · {test_visits} {}",
                out.dim("(live)"),
                out.dim("(test)")
            )
        } else {
            format!("{live_visits} this week {}", out.dim("(live)"))
        }
    } else {
        format!("{test_visits} this week {}", out.dim("(test)"))
    };
    out.say(format!("  {:<7} {visits}", "Visits"));

    let bill = &v["bill"];
    let bill_text = if bill.is_null() {
        if matches!(live_state, "online" | "not_responding") {
            "nothing extra for this app".to_string()
        } else {
            "nothing: test versions are free".to_string()
        }
    } else {
        let cents = bill["next_charge_cents"].as_i64();
        match (
            future(parse_time(&bill["free_until"])),
            parse_time(&bill["next_charge_on"]),
            parse_time(&bill["ends_on"]),
        ) {
            (_, _, Some(end)) => format!("ends on {}, nothing after", day(end)),
            (Some(until), _, _) => format!(
                "free until {}, then {} a month",
                day(until),
                cents.map(money).unwrap_or_else(|| "$15".into())
            ),
            (None, Some(next), _) => {
                let card = bill["card_last4"]
                    .as_str()
                    .map(|c| format!(", card ending {c}"))
                    .unwrap_or_default();
                format!(
                    "{} on {}{card}",
                    cents.map(money).unwrap_or_default(),
                    day(next)
                )
            }
            _ => "nothing due".to_string(),
        }
    };
    out.say(format!("  {:<7} {bill_text}", "Bill"));

    let test_is_newer = v["test_is_newer"].as_bool().unwrap_or(false);
    let (hint, next) = if test_state == "none" {
        (
            "Put it on a free test address:".to_string(),
            format!("cleen deploy{suffix}"),
        )
    } else if live_state == "none" {
        (
            "Ready for real visitors?".to_string(),
            format!("cleen live{suffix}"),
        )
    } else if live_state == "offline" {
        ("Back online:".to_string(), format!("cleen live{suffix}"))
    } else if test_is_newer {
        (
            "The test version is newer than live. Send it:".to_string(),
            format!("cleen live{suffix}"),
        )
    } else {
        (
            "Changed something?".to_string(),
            format!("cleen deploy{suffix}"),
        )
    };
    out.say(format!("  {}", out.dim(&format!("{hint} {next}"))));

    let mut fields = as_map(v.clone());
    fields.insert("project".into(), json!(project));
    out.ok(Value::Object(fields), Some(&next))
}

// ---------------------------------------------------------------- cleen logs

pub fn logs(app: Option<String>, live: bool, last: u32, json_out: bool) -> i32 {
    let out = Out::new("logs", json_out);
    let project = match project_name(&out, app.clone()) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let suffix = app
        .as_ref()
        .map(|a| format!(" --app {a}"))
        .unwrap_or_default();
    let session = match need_session(&out) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let which = if live { "live" } else { "test" };
    let lines = last.clamp(1, 1000);
    let path = format!(
        "/v1/projects/{}/logs?which={which}&lines={lines}",
        api::encode(&project)
    );
    let rerun = format!("cleen logs{}{suffix}", if live { " --live" } else { "" });
    let answer = match session.get(&path) {
        Ok(a) => a,
        Err(e) => return unreachable(&out, &e, &rerun),
    };
    match (answer.status, answer.error()) {
        (200, _) => {
            let lines = lines_of(&answer.body, "lines");
            if lines.is_empty() {
                out.say(out.dim("No lines yet."));
            }
            for line in &lines {
                out.say(format!("  {}", out.dim(line)));
            }
            out.ok(
                json!({"project": project, "which": which, "deploy_id": answer.body["deploy_id"], "lines": lines}),
                None,
            )
        }
        (404, "nothing_ran") => {
            let m = answer.message();
            out.say(&m);
            let next = if live {
                format!("cleen live{suffix}")
            } else {
                format!("cleen deploy{suffix}")
            };
            out.say(format!("Start it: {}", out.bold(&next)));
            out.fail(
                "nothing_ran",
                &m,
                json!({"project": project, "which": which}),
                Some(&next),
            )
        }
        (401, _) => signed_out(&out, &session),
        (404, _) => not_found(&out, &session, &project),
        _ => other_error(&out, &answer, Some(&rerun)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn project_names() {
        assert!(valid_project_name("booking"));
        assert!(valid_project_name("my-app-2"));
        assert!(!valid_project_name("ab"));
        assert!(!valid_project_name("-abc"));
        assert!(!valid_project_name("abc-"));
        assert!(!valid_project_name("Booking"));
        assert!(!valid_project_name("shop-preview"));
        assert!(!valid_project_name(&"a".repeat(33)));
        assert_eq!(name_from_folder("My Booking"), "my-booking");
        assert_eq!(name_from_folder("shop-preview"), "shop");
        assert_eq!(name_from_folder("__x__"), "x");
        assert_eq!(name_from_folder(&"ab-".repeat(20)).len(), 32);
    }

    #[test]
    fn server_choice_prefers_the_local_one_cloud_runs() {
        let servers = vec!["1.9.107".to_string(), "1.9.153".to_string()];
        assert_eq!(
            pick_server(&servers, Some("1.9.153")).as_deref(),
            Some("1.9.153")
        );
        assert_eq!(
            pick_server(&servers, Some("1.9.200")).as_deref(),
            Some("1.9.153")
        );
        assert_eq!(pick_server(&servers, None).as_deref(), Some("1.9.153"));
        assert_eq!(pick_server(&[], Some("1.9.153")), None);
    }

    #[test]
    fn money_and_hints() {
        assert_eq!(money(1500), "$15");
        assert_eq!(money(450), "$4.50");
        let trial = json!({"plan": "none", "free": false, "cents": 1500, "interval": "month", "free_days": 14,
            "free_until": "2999-12-29T12:00:00.000Z", "part_period_cents": 0});
        assert_eq!(go_live_hint(&trial), "your own address, 14 days free");
        assert_eq!(
            price_line(&trial, true).unwrap(),
            "Free until 29 Dec, then $15 a month. You add a card on the next page; nothing is charged before then."
        );
        let paid = json!({"plan": "cloud-only", "free": false, "cents": 1500, "interval": "month", "free_days": 0,
            "free_until": null, "part_period_cents": 0});
        assert_eq!(price_line(&paid, false).unwrap(), "$15 a month.");
        assert_eq!(go_live_hint(&paid), "your own address, $15 a month");
        assert_eq!(
            price_line(&json!({"free": true}), false).unwrap(),
            "Free for you (early access)."
        );
        assert_eq!(price_line(&Value::Null, false), None);
    }

    #[test]
    fn color_codes_are_removed_from_log_lines() {
        assert_eq!(
            plain_text(
                "\u{1b}[2m2026-12-16T03:01:31Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m Server listening"
            ),
            "2026-12-16T03:01:31Z  INFO Server listening"
        );
        assert_eq!(plain_text("GET / 200 3ms"), "GET / 200 3ms");
    }

    #[test]
    fn times_read_plainly() {
        let now = Utc.with_ymd_and_hms(2026, 12, 15, 18, 0, 0).unwrap();
        assert_eq!(
            when_at(now - chrono::Duration::seconds(20), now),
            "just now"
        );
        assert_eq!(
            when_at(now - chrono::Duration::minutes(3), now),
            "3 min ago"
        );
        assert_eq!(
            when_at(now - chrono::Duration::days(9), now),
            day(now - chrono::Duration::days(9))
        );
    }
}
