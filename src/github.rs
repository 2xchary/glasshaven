//! The GitHub card: your open pull requests (with their checks and reviews)
//! and the ones waiting on your review.
//!
//! Two ways in:
//! - Sign in with a code (GitHub's "device flow"): the card shows a short code,
//!   the page github.com/login/device opens, you type the code and approve.
//!   Needs CLIENT_ID, from an OAuth app with "Enable Device Flow" ticked. The
//!   client ID is public; no client secret is used (or allowed in this repo).
//! - A shortcut: if the GitHub CLI (`gh`) is signed in, its sign-in is borrowed
//!   each refresh (`gh auth token`) and never saved.
//!
//! A token from signing in with a code is saved encrypted with Windows' own
//! data protection (only this Windows user can read it), in %APPDATA%\Homebase.
//! Tokens, codes and replies are never logged.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;

/// The OAuth app's client ID (public). Empty = sign-in with a code isn't set up;
/// the GitHub CLI shortcut still works.
pub const CLIENT_ID: &str = "Ov23lihoapQHMTXPh4CL";
/// Read access to private repos needs "repo" (GitHub has no read-only scope for them).
const SCOPE: &str = "repo";
const USER_AGENT: &str = "User-Agent: Glasshaven";

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Checks {
    Passing,
    Failing,
    Running,
    None,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Review {
    Approved,
    ChangesRequested,
    Waiting,
    None,
}

#[derive(Clone, Debug)]
pub struct Pr {
    pub title: String,
    pub repo: String,
    pub number: u64,
    pub url: String,
    pub draft: bool,
    pub checks: Checks,
    pub review: Review,
    pub author: String,
}

#[derive(Clone, Debug, Default)]
pub struct Prs {
    pub login: String,
    pub mine: Vec<Pr>,
    pub mine_total: u64,
    pub to_review: Vec<Pr>,
    pub review_total: u64,
}

/// What the card shows.
#[derive(Clone, Debug)]
pub enum GitHub {
    /// Just started: looking for a saved sign-in or the GitHub CLI.
    Checking,
    SignedOut { note: String },
    /// Asking GitHub for a code.
    Starting,
    /// Waiting for the code to be entered on github.com/login/device.
    Code { user_code: String, page: String },
    Connected { via_cli: bool, prs: Option<Prs>, note: String },
}

/// News from a worker thread, handled on the main thread.
pub enum Event {
    Code { user_code: String, page: String },
    Token(String),
    SignInFailed(String),
    /// A fetch finished. `via_cli`: it used the GitHub CLI's sign-in.
    Fetched { via_cli: bool, result: Fetch },
    /// Nothing to sign in with (no saved token, no GitHub CLI).
    NoSignIn,
}

pub enum Fetch {
    Ok(Prs),
    /// GitHub said the token is no good any more (401).
    SignedOut,
    Failed(String),
}

// ---------- Signing in with a code ----------

pub struct DeviceCode {
    pub user_code: String,
    pub page: String,
    device_code: String,
    interval: u64,
    expires_in: u64,
}

fn post_form(path: &str, body: &str) -> Option<serde_json::Value> {
    let headers = ["Accept: application/json", "Content-Type: application/x-www-form-urlencoded", USER_AGENT];
    let (_, text) = crate::http::request("POST", "github.com", path, &headers, Some(body.as_bytes()), 100_000)?;
    serde_json::from_str(&text).ok()
}

pub fn request_code() -> Result<DeviceCode, String> {
    if CLIENT_ID.is_empty() {
        return Err("Sign-in with a code isn't set up yet".into());
    }
    let v = post_form("/login/device/code", &format!("client_id={CLIENT_ID}&scope={SCOPE}")).ok_or("Couldn't reach GitHub")?;
    if let Some(e) = v["error"].as_str() {
        return Err(sign_in_error(e));
    }
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    let code = DeviceCode {
        user_code: s("user_code"),
        page: s("verification_uri"),
        device_code: s("device_code"),
        interval: v["interval"].as_u64().unwrap_or(5).max(1),
        expires_in: v["expires_in"].as_u64().unwrap_or(900),
    };
    if code.user_code.is_empty() || code.device_code.is_empty() {
        return Err("GitHub didn't send a code".into());
    }
    Ok(code)
}

/// Asks GitHub every few seconds whether the code was entered, until it was,
/// it ran out, it was turned down, or `keep_going` says to stop (cancelled).
pub fn wait_for_token(code: &DeviceCode, keep_going: impl Fn() -> bool) -> Result<String, String> {
    let mut interval = code.interval;
    let started = std::time::Instant::now();
    let body = format!(
        "client_id={CLIENT_ID}&device_code={}&grant_type=urn:ietf:params:oauth:grant-type:device_code",
        code.device_code
    );
    loop {
        // Sleep in short steps so a cancel is noticed quickly.
        for _ in 0..interval * 4 {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if !keep_going() {
                return Err(String::new());
            }
        }
        if started.elapsed().as_secs() > code.expires_in {
            return Err("The code ran out. Try again.".into());
        }
        // A dropped connection is just tried again next time round.
        let Some(v) = post_form("/login/oauth/access_token", &body) else { continue };
        if let Some(t) = v["access_token"].as_str() {
            return Ok(t.to_string());
        }
        // Errors come back with status 200 and an "error" field.
        match v["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => interval = v["interval"].as_u64().unwrap_or(interval + 5),
            Some(e) => return Err(sign_in_error(e)),
            None => {}
        }
    }
}

fn sign_in_error(e: &str) -> String {
    match e {
        "expired_token" => "The code ran out. Try again.",
        "access_denied" => "Sign-in was cancelled on GitHub",
        "device_flow_disabled" => "Turn on \"Enable Device Flow\" in the GitHub app settings",
        "incorrect_client_credentials" => "The GitHub app's client ID is wrong",
        _ => "GitHub sign-in didn't work",
    }
    .into()
}

/// The page to open must really be GitHub's.
pub fn safe_page(url: &str) -> bool {
    url.starts_with("https://github.com/")
}

// ---------- The GitHub CLI shortcut ----------

/// The GitHub CLI's sign-in, if it is installed and signed in. Not saved.
pub fn cli_token() -> Option<String> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let run = |exe: &str| {
        std::process::Command::new(exe)
            .args(["auth", "token", "--hostname", "github.com"])
            .creation_flags(NO_WINDOW)
            .output()
            .ok()
            .filter(|o| o.status.success())
    };
    let out = run("gh").or_else(|| run(r"C:\Program Files\GitHub CLI\gh.exe"))?;
    let token = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!token.is_empty() && !token.contains(char::is_whitespace)).then_some(token)
}

// ---------- Keeping the token ----------

fn token_file() -> PathBuf {
    crate::store::folder().join("github.token")
}

/// Encrypts or decrypts with Windows' data protection (tied to this Windows user).
fn protect(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if encrypt {
            CryptProtectData(&input, windows::core::w!("Glasshaven GitHub"), None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        }
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as _));
        Some(bytes)
    }
}

pub fn load_token() -> Option<String> {
    let sealed = std::fs::read(token_file()).ok()?;
    String::from_utf8(protect(&sealed, false)?).ok().filter(|t| !t.is_empty())
}

pub fn save_token(token: &str) -> bool {
    let Some(sealed) = protect(token.as_bytes(), true) else { return false };
    let _ = std::fs::create_dir_all(crate::store::folder());
    std::fs::write(token_file(), sealed).is_ok()
}

pub fn forget_token() {
    let _ = std::fs::remove_file(token_file());
}

// ---------- Fetching ----------

const QUERY: &str = r#"query {
  viewer {
    login
    pullRequests(first: 8, states: OPEN, orderBy: {field: UPDATED_AT, direction: DESC}) {
      totalCount
      nodes { title number url isDraft reviewDecision repository { nameWithOwner }
        commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } }
    }
  }
  search(query: "is:pr is:open archived:false review-requested:@me", type: ISSUE, first: 8) {
    issueCount
    nodes { ... on PullRequest { title number url isDraft repository { nameWithOwner } author { login }
      commits(last: 1) { nodes { commit { statusCheckRollup { state } } } } } }
  }
}"#;

pub fn fetch(token: &str) -> Fetch {
    let auth = format!("Authorization: bearer {token}");
    let headers = [auth.as_str(), "Accept: application/json", "Content-Type: application/json", USER_AGENT];
    let body = serde_json::json!({ "query": QUERY }).to_string();
    let Some((status, text)) = crate::http::request("POST", "api.github.com", "/graphql", &headers, Some(body.as_bytes()), 2_000_000)
    else {
        return Fetch::Failed("Couldn't reach GitHub".into());
    };
    if status == 401 {
        return Fetch::SignedOut;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Fetch::Failed(format!("GitHub answered {status}"));
    };
    let data = &v["data"];
    if data.is_null() {
        return Fetch::Failed(format!("GitHub answered {status}"));
    }
    let viewer = &data["viewer"];
    let list = |nodes: &serde_json::Value| -> Vec<Pr> {
        nodes.as_array().map(|a| a.iter().filter_map(pr_of).collect()).unwrap_or_default()
    };
    Fetch::Ok(Prs {
        login: viewer["login"].as_str().unwrap_or_default().to_string(),
        mine: list(&viewer["pullRequests"]["nodes"]),
        mine_total: viewer["pullRequests"]["totalCount"].as_u64().unwrap_or(0),
        to_review: list(&data["search"]["nodes"]),
        review_total: data["search"]["issueCount"].as_u64().unwrap_or(0),
    })
}

fn pr_of(n: &serde_json::Value) -> Option<Pr> {
    let url = n["url"].as_str()?.to_string();
    if !safe_page(&url) {
        return None;
    }
    let checks = match n["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str() {
        Some("SUCCESS") => Checks::Passing,
        Some("FAILURE" | "ERROR") => Checks::Failing,
        Some("PENDING" | "EXPECTED") => Checks::Running,
        _ => Checks::None,
    };
    let review = match n["reviewDecision"].as_str() {
        Some("APPROVED") => Review::Approved,
        Some("CHANGES_REQUESTED") => Review::ChangesRequested,
        Some("REVIEW_REQUIRED") => Review::Waiting,
        _ => Review::None,
    };
    Some(Pr {
        title: n["title"].as_str().unwrap_or_default().to_string(),
        repo: n["repository"]["nameWithOwner"].as_str().unwrap_or_default().to_string(),
        number: n["number"].as_u64().unwrap_or(0),
        url,
        draft: n["isDraft"].as_bool().unwrap_or(false),
        checks,
        review,
        author: n["author"]["login"].as_str().unwrap_or_default().to_string(),
    })
}

/// Puts text on the clipboard (the sign-in code, so it can just be pasted).
pub fn set_clipboard(text: &str) {
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(g) = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2) {
            let p = GlobalLock(g) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                let _ = GlobalUnlock(g);
                // The clipboard owns the memory from here on.
                let _ = SetClipboardData(CF_UNICODETEXT, HANDLE(g.0));
            }
        }
        let _ = CloseClipboard();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_pull_request() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"title":"Fix it","number":12,"url":"https://github.com/a/b/pull/12","isDraft":false,
            "reviewDecision":"APPROVED","repository":{"nameWithOwner":"a/b"},"author":{"login":"x"},
            "commits":{"nodes":[{"commit":{"statusCheckRollup":{"state":"FAILURE"}}}]}}"#,
        )
        .unwrap();
        let pr = pr_of(&v).unwrap();
        assert_eq!((pr.number, pr.checks, pr.review), (12, Checks::Failing, Review::Approved));
        assert_eq!(pr.repo, "a/b");
    }

    #[test]
    fn only_github_pages_open() {
        assert!(safe_page("https://github.com/login/device"));
        assert!(!safe_page("https://evil.example/github.com/"));
    }

    /// Live: needs the GitHub CLI signed in. `cargo test -- --ignored live_fetch`
    #[test]
    #[ignore]
    fn live_fetch() {
        let token = cli_token().expect("gh is signed in");
        match fetch(&token) {
            Fetch::Ok(prs) => assert!(!prs.login.is_empty()),
            Fetch::SignedOut => panic!("signed out"),
            Fetch::Failed(e) => panic!("{e}"),
        }
        assert!(matches!(fetch("not-a-token"), Fetch::SignedOut));
    }

    /// Live: GitHub answers the code request in JSON (here, an error for a made-up app).
    #[test]
    #[ignore]
    fn live_code_request_shape() {
        let v = post_form("/login/device/code", "client_id=Iv1.0000000000000000&scope=repo").expect("a JSON reply");
        assert!(v["error"].is_string() || v["user_code"].is_string(), "{v}");
    }

    /// Live: the real app hands out a sign-in code (Device Flow is on).
    #[test]
    #[ignore]
    fn live_device_flow_enabled() {
        match request_code() {
            Ok(c) => assert!(!c.user_code.is_empty() && safe_page(&c.page)),
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn token_round_trips_through_protection() {
        let sealed = protect(b"secret", true).unwrap();
        assert_ne!(sealed, b"secret");
        assert_eq!(protect(&sealed, false).unwrap(), b"secret");
    }
}
