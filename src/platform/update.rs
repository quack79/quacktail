// SPDX-License-Identifier: GPL-3.0-only
//! Manual "Check for Updates" against the GitHub Releases API.
//!
//! The network request runs on a short-lived worker thread so the UI never
//! blocks. Shared state lives in a process-wide mutex; a generation counter
//! makes sure an older worker cannot overwrite the result of a newer check.

use std::any::Any;
use std::cmp::Ordering;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

use eframe::egui;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

use crate::actions::{Action, ActionId, ActionRegistry, Menu, MenuPlacement};
use crate::platform::logging;

const API_URL: &str = "https://api.github.com/repos/quack79/quacktail/releases/latest";
const RELEASES_URL: &str = "https://github.com/quack79/quacktail/releases";
const MSG_NO_RELEASES: &str = "No releases yet.";
const MSG_NETWORK_ERROR: &str = "Could not check for updates (network or server error).";
const MSG_PARSE_ERROR: &str = "Could not parse the update information.";
const WORKER_THREAD_NAME: &str = "quacktail-update-check";
/// End-to-end deadline for one update check, including DNS, connect, TLS, and
/// reading the response body.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

pub(crate) const CHECK: ActionId = ActionId("help.check_updates");

#[derive(Debug, Clone, PartialEq, Eq)]
enum CheckState {
    Checking,
    UpToDate,
    UpdateAvailable { version: String, url: String },
    Error(String),
}

struct UpdateShared {
    generation: u64,
    open: bool,
    in_flight: bool,
    state: CheckState,
}

impl Default for UpdateShared {
    fn default() -> Self {
        Self {
            generation: 0,
            open: false,
            in_flight: false,
            state: CheckState::Checking,
        }
    }
}

fn shared() -> &'static Mutex<UpdateShared> {
    static SHARED: OnceLock<Mutex<UpdateShared>> = OnceLock::new();
    SHARED.get_or_init(|| Mutex::new(UpdateShared::default()))
}

fn lock_shared() -> MutexGuard<'static, UpdateShared> {
    shared()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) fn register(registry: &mut ActionRegistry) {
    registry.register(Action {
        id: CHECK,
        label: "Check for Updates…",
        shortcut: None,
        enabled: |_| true,
        run: |state| start_check(state.ctx.clone()),
        menu: Some(MenuPlacement::new(Menu::Help, 20)),
    });
}

/// Prepares the shared state for a check. Returns the generation of a newly
/// started worker, or `None` when a check is already in flight (the existing
/// worker is reused instead of spawning another one).
fn begin_check(shared: &mut UpdateShared) -> Option<u64> {
    shared.open = true;
    if shared.in_flight {
        return None;
    }
    shared.generation = shared.generation.wrapping_add(1);
    shared.state = CheckState::Checking;
    shared.in_flight = true;
    Some(shared.generation)
}

/// Records the worker's result if it is still the active generation.
fn finish_check(shared: &mut UpdateShared, generation: u64, result: CheckState) -> bool {
    if shared.generation != generation {
        return false;
    }
    shared.in_flight = false;
    shared.state = result;
    true
}

fn start_check(ctx: egui::Context) {
    let Some(generation) = begin_check(&mut lock_shared()) else {
        ctx.request_repaint();
        return;
    };

    let worker_ctx = ctx.clone();
    let spawn_result = thread::Builder::new()
        .name(WORKER_THREAD_NAME.to_string())
        .spawn(move || {
            let result = run_update_check();
            let accepted = finish_check(&mut lock_shared(), generation, result);
            if accepted {
                worker_ctx.request_repaint();
            }
        });

    if spawn_result.is_err() {
        finish_check(
            &mut lock_shared(),
            generation,
            CheckState::Error(MSG_NETWORK_ERROR.to_string()),
        );
        ctx.request_repaint();
    }
}

/// Polls the worker's shared state and draws the dialog while it is open.
pub(crate) fn window(ctx: &egui::Context) {
    let (mut open, state) = {
        let guard = lock_shared();
        (guard.open, guard.state.clone())
    };
    if !open {
        return;
    }

    let mut close_clicked = false;
    egui::Window::new("Check for Updates")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .show(ctx, |ui| match &state {
            CheckState::Checking => {
                ui.label("Checking for updates…");
            }
            CheckState::UpToDate => {
                ui.label(format!(
                    "You are up to date (v{}).",
                    crate::platform::VERSION
                ));
            }
            CheckState::UpdateAvailable { version, url } => {
                ui.label(format!("New version {version} has been released."));
                ui.horizontal(|ui| {
                    if ui.button("Open release page").clicked() {
                        crate::platform::open_url(url);
                    }
                    if ui.button("Close").clicked() {
                        close_clicked = true;
                    }
                });
            }
            CheckState::Error(message) => {
                ui.label(message);
                if ui.button("Close").clicked() {
                    close_clicked = true;
                }
            }
        });

    if !open || close_clicked {
        lock_shared().open = false;
    }
}

fn build_update_agent(timeout: Duration) -> ureq::Agent {
    // ureq defaults to Rustls even when only native-tls is compiled in; pick
    // native-tls explicitly and validate certificates with the OS trust store.
    let tls = TlsConfig::builder()
        .provider(TlsProvider::NativeTls)
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build();
    ureq::Agent::new_with_config(config)
}

fn fetch_release(
    agent: &ureq::Agent,
    url: &str,
    token: Option<&str>,
) -> Result<CheckState, &'static str> {
    let mut request = agent
        .get(url)
        .header("User-Agent", "QuackTail")
        .header("Accept", "application/vnd.github+json");
    if let Some(token) = token {
        request = request.header("Authorization", format!("Bearer {token}"));
    }
    let mut response = request.call().map_err(|error| classify_error(&error))?;
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|_| MSG_NETWORK_ERROR)?;
    Ok(parse_release_response(&body))
}

fn check_for_update() -> CheckState {
    check_for_update_with_token(None)
}

fn check_for_update_with_token(token: Option<&str>) -> CheckState {
    let agent = build_update_agent(CHECK_TIMEOUT);
    match fetch_release(&agent, API_URL, token) {
        Ok(state) => state,
        Err(message) => CheckState::Error(message.to_string()),
    }
}

/// Runs the update check worker body with panics contained: a panic is logged
/// as a warning instead of triggering the process crash hook and dialog, and
/// the check still finishes with a normal error state.
fn run_update_check() -> CheckState {
    contain_panics(check_for_update)
}

fn contain_panics<F>(run: F) -> CheckState
where
    F: FnOnce() -> CheckState,
{
    let result = catch_unwind(AssertUnwindSafe(|| logging::suppress_panic_hook_while(run)));
    match result {
        Ok(state) => {
            match &state {
                CheckState::UpToDate => logging::info("update check: up to date"),
                CheckState::UpdateAvailable { version, .. } => {
                    logging::info(&format!("update check: version {version} is available"));
                }
                CheckState::Error(message) => {
                    logging::warn(&format!("update check failed: {message}"));
                }
                CheckState::Checking => {}
            }
            state
        }
        Err(payload) => {
            let message = panic_payload_message(payload.as_ref());
            logging::warn(&format!("update check panicked: {message}"));
            CheckState::Error(MSG_NETWORK_ERROR.to_string())
        }
    }
}

fn panic_payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn classify_error(error: &ureq::Error) -> &'static str {
    match error {
        ureq::Error::StatusCode(status) => classify_status(*status),
        _ => MSG_NETWORK_ERROR,
    }
}

fn classify_status(status: u16) -> &'static str {
    if status == 404 {
        MSG_NO_RELEASES
    } else {
        MSG_NETWORK_ERROR
    }
}

fn parse_release_response(body: &str) -> CheckState {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return CheckState::Error(MSG_PARSE_ERROR.to_string());
    };
    let Some(tag) = json.get("tag_name").and_then(serde_json::Value::as_str) else {
        return CheckState::Error(MSG_PARSE_ERROR.to_string());
    };
    let Some(latest) = parse_version(tag) else {
        return CheckState::Error(MSG_PARSE_ERROR.to_string());
    };
    let Some(current) = parse_version(crate::platform::VERSION) else {
        return CheckState::Error(MSG_PARSE_ERROR.to_string());
    };

    if latest > current {
        let url = json
            .get("html_url")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .unwrap_or(RELEASES_URL)
            .to_string();
        let version = strip_version_prefix(tag.trim()).to_string();
        CheckState::UpdateAvailable { version, url }
    } else {
        CheckState::UpToDate
    }
}

fn strip_version_prefix(version: &str) -> &str {
    version
        .strip_prefix('v')
        .or_else(|| version.strip_prefix('V'))
        .unwrap_or(version)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre_release: Vec<String>,
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(
                || match (self.pre_release.is_empty(), other.pre_release.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => compare_pre_release(&self.pre_release, &other.pre_release),
                },
            )
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn parse_version(raw: &str) -> Option<Version> {
    let trimmed = strip_version_prefix(raw.trim());
    if trimmed.is_empty() {
        return None;
    }

    let (without_build, build) = match trimmed.split_once('+') {
        Some((main, build)) => (main, Some(build)),
        None => (trimmed, None),
    };
    if let Some(build) = build {
        validate_identifiers(build)?;
    }

    let (core, pre_release) = match without_build.split_once('-') {
        Some((core, pre)) => {
            validate_identifiers(pre)?;
            let identifiers = pre.split('.').map(str::to_string).collect();
            (core, identifiers)
        }
        None => (without_build, Vec::new()),
    };

    let mut parts = core.split('.');
    let major = parse_numeric_part(parts.next()?)?;
    let minor = match parts.next() {
        Some(part) => parse_numeric_part(part)?,
        None => 0,
    };
    let patch = match parts.next() {
        Some(part) => parse_numeric_part(part)?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }

    Some(Version {
        major,
        minor,
        patch,
        pre_release,
    })
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

fn validate_identifiers(value: &str) -> Option<()> {
    if value.is_empty() {
        return None;
    }
    for identifier in value.split('.') {
        if identifier.is_empty()
            || !identifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        {
            return None;
        }
    }
    Some(())
}

fn compare_pre_release(left: &[String], right: &[String]) -> Ordering {
    for (left_id, right_id) in left.iter().zip(right.iter()) {
        let ordering = compare_pre_identifier(left_id, right_id);
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    left.len().cmp(&right.len())
}

fn compare_pre_identifier(left: &str, right: &str) -> Ordering {
    let left_numeric = is_numeric_identifier(left);
    let right_numeric = is_numeric_identifier(right);
    match (left_numeric, right_numeric) {
        (true, true) => compare_numeric_strings(left, right),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}

fn is_numeric_identifier(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn compare_numeric_strings(left: &str, right: &str) -> Ordering {
    let left = left.trim_start_matches('0');
    let right = right.trim_start_matches('0');
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::mpsc;

    #[test]
    fn update_agent_enforces_a_global_deadline() {
        let agent = build_update_agent(CHECK_TIMEOUT);
        assert_eq!(agent.config().timeouts().global, Some(CHECK_TIMEOUT));
    }

    #[test]
    fn update_agent_uses_native_tls_with_platform_roots() {
        let agent = build_update_agent(CHECK_TIMEOUT);
        let tls = agent.config().tls_config();
        assert_eq!(tls.provider(), TlsProvider::NativeTls);
        assert!(matches!(tls.root_certs(), RootCerts::PlatformVerifier));
    }

    #[test]
    fn live_update_check_over_https() {
        let run_live = std::env::var_os("CI").is_some()
            || std::env::var_os("QUACKTAIL_LIVE_UPDATE_TEST").is_some();
        if !run_live {
            eprintln!("skipping live HTTPS update check; set QUACKTAIL_LIVE_UPDATE_TEST=1 to run");
            return;
        }
        let token = std::env::var("GITHUB_TOKEN")
            .ok()
            .filter(|token| !token.is_empty());
        let mut last = None;
        for attempt in 0..3 {
            if attempt > 0 {
                thread::sleep(Duration::from_secs(2));
            }
            let state = check_for_update_with_token(token.as_deref());
            match state {
                CheckState::UpToDate | CheckState::UpdateAvailable { .. } => return,
                other => last = Some(other),
            }
        }
        panic!("live update check failed: {last:?}");
    }

    #[test]
    fn panicking_update_check_is_contained() {
        let result = contain_panics(|| panic!("boom"));
        assert_eq!(result, CheckState::Error(MSG_NETWORK_ERROR.to_string()));
    }

    #[test]
    fn repeated_checks_coalesce_while_one_is_in_flight() {
        let mut shared = UpdateShared::default();
        let first = begin_check(&mut shared).expect("first check starts a worker");
        assert!(shared.open);
        assert!(shared.in_flight);
        assert_eq!(begin_check(&mut shared), None);
        assert_eq!(shared.generation, first);
        assert_eq!(shared.state, CheckState::Checking);

        assert!(finish_check(&mut shared, first, CheckState::UpToDate));
        assert!(!shared.in_flight);
        assert_eq!(shared.state, CheckState::UpToDate);

        let second = begin_check(&mut shared).expect("check starts again after completion");
        assert_ne!(second, first);
        assert!(!finish_check(
            &mut shared,
            first,
            CheckState::Error("stale".into())
        ));
        assert_eq!(shared.state, CheckState::Checking);
    }

    #[test]
    fn stalled_update_request_reaches_bounded_error_state() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind local listener");
        let addr = listener.local_addr().expect("local addr");
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server = thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                while !server_stop.load(AtomicOrdering::Relaxed) {
                    thread::sleep(Duration::from_millis(10));
                }
                drop(stream);
            }
        });

        let agent = build_update_agent(Duration::from_millis(200));
        let url = format!("http://{addr}/latest");
        let (tx, rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = fetch_release(&agent, &url, None);
            let _ = tx.send(result);
        });

        let received = rx.recv_timeout(Duration::from_secs(5));
        stop.store(true, AtomicOrdering::Relaxed);
        let _ = server.join();
        let result = received.expect("update check must finish within a bounded time");
        let _ = worker.join();
        assert_eq!(result, Err(MSG_NETWORK_ERROR));
    }

    fn newer_version_tag() -> (String, String) {
        let current = parse_version(crate::platform::VERSION).expect("crate version parses");
        let version = format!("{}.0.0", current.major + 1);
        (format!("v{version}"), version)
    }

    #[test]
    fn parses_semver_with_prefix_and_defaults() {
        let version = parse_version("  v01.002.0003  ").expect("valid version");
        assert_eq!((version.major, version.minor, version.patch), (1, 2, 3));
        assert!(version.pre_release.is_empty());

        let version = parse_version("V1.2").expect("missing patch defaults to zero");
        assert_eq!((version.major, version.minor, version.patch), (1, 2, 0));

        let version = parse_version("2").expect("missing minor and patch default to zero");
        assert_eq!((version.major, version.minor, version.patch), (2, 0, 0));
    }

    #[test]
    fn parses_pre_release_and_ignores_build_metadata() {
        let version = parse_version("v1.0.0-rc.1+build.5").expect("valid version");
        assert_eq!(version.pre_release, vec!["rc".to_string(), "1".to_string()]);
        assert_eq!(version, parse_version("1.0.0-rc.1").expect("valid version"));
        assert_eq!(
            parse_version("1.0.0+build.1"),
            parse_version("1.0.0+build.2")
        );
    }

    #[test]
    fn rejects_malformed_versions() {
        for malformed in [
            "",
            "v",
            "V",
            "abc",
            "1.x.3",
            "1.2.3.4",
            "1.0.0-",
            "1.0.0+",
            "1.0.0-rc..1",
            "1.0.0-rc!",
            "1.0.0+build!",
            "1.2.3-",
        ] {
            assert!(
                parse_version(malformed).is_none(),
                "expected {malformed:?} to be rejected"
            );
        }
    }

    #[test]
    fn orders_versions_and_pre_releases() {
        let release = parse_version("1.0.0").expect("valid version");
        let rc1 = parse_version("1.0.0-rc.1").expect("valid version");
        let rc2 = parse_version("1.0.0-rc.2").expect("valid version");
        let beta = parse_version("1.0.0-beta").expect("valid version");
        let numeric_pre = parse_version("1.0.0-1").expect("valid version");

        assert!(release > rc1);
        assert!(rc2 > rc1);
        assert!(rc1 > beta);
        assert!(beta > numeric_pre);
        assert!(parse_version("1.0.0-rc.1+build").expect("valid") > beta);
        assert!(parse_version("1.10.0").expect("valid") > parse_version("1.2.9").expect("valid"));
        assert_eq!(parse_version("1.0.0-rc.1"), parse_version("v1.0.0-rc.1"));
    }

    #[test]
    fn parses_release_payload_with_newer_tag() {
        let (tag, version) = newer_version_tag();
        let body = format!(
            r#"{{"tag_name":"{tag}","html_url":"https://example.com/releases/v{version}"}}"#
        );
        assert_eq!(
            parse_release_response(&body),
            CheckState::UpdateAvailable {
                version: version.clone(),
                url: format!("https://example.com/releases/v{version}"),
            }
        );
    }

    #[test]
    fn falls_back_to_releases_url_when_html_url_missing() {
        let (tag, version) = newer_version_tag();
        let body = format!(r#"{{"tag_name":"{tag}"}}"#);
        assert_eq!(
            parse_release_response(&body),
            CheckState::UpdateAvailable {
                version,
                url: RELEASES_URL.to_string(),
            }
        );

        let body = format!(r#"{{"tag_name":"{tag}","html_url":""}}"#);
        assert_eq!(
            parse_release_response(&body),
            CheckState::UpdateAvailable {
                version: version_from_tag(&tag),
                url: RELEASES_URL.to_string(),
            }
        );
    }

    fn version_from_tag(tag: &str) -> String {
        strip_version_prefix(tag.trim()).to_string()
    }

    #[test]
    fn reports_up_to_date_for_same_or_older_tag() {
        let current = crate::platform::VERSION;
        let body = format!(r#"{{"tag_name":"v{current}"}}"#);
        assert_eq!(parse_release_response(&body), CheckState::UpToDate);

        let body = r#"{"tag_name":"v0.0.1"}"#;
        assert_eq!(parse_release_response(body), CheckState::UpToDate);
    }

    #[test]
    fn reports_parse_error_for_invalid_payload_or_tag() {
        let expected = CheckState::Error(MSG_PARSE_ERROR.to_string());
        assert_eq!(parse_release_response("not json"), expected);
        assert_eq!(parse_release_response("{}"), expected);
        assert_eq!(parse_release_response(r#"{"tag_name":123}"#), expected);
        assert_eq!(
            parse_release_response(r#"{"tag_name":"not-a-version"}"#),
            expected
        );
        assert_eq!(parse_release_response(r#"{"tag_name":"v"}"#), expected);
    }

    #[test]
    fn classifies_http_status_errors() {
        assert_eq!(classify_status(404), MSG_NO_RELEASES);
        assert_eq!(classify_status(500), MSG_NETWORK_ERROR);
        assert_eq!(classify_status(403), MSG_NETWORK_ERROR);
        assert_eq!(
            classify_error(&ureq::Error::StatusCode(404)),
            MSG_NO_RELEASES
        );
        assert_eq!(
            classify_error(&ureq::Error::StatusCode(502)),
            MSG_NETWORK_ERROR
        );
        assert_eq!(
            classify_error(&ureq::Error::HostNotFound),
            MSG_NETWORK_ERROR
        );
    }
}
