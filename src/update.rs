//! Update check: asks GitHub for the newest release of Spectrum and compares its tag with this version.
//!
//! The only network use in Spectrum, and it is off until the user turns on "Check for updates daily" or
//! presses "Check for updates now". One HTTPS GET to the public releases API; nothing is sent but a generic
//! user agent. Nothing is downloaded or installed: the user is pointed at the release page in the browser.

use windows_sys::Win32::Networking::WinHttp::*;

const HOST: &str = "api.github.com";
const PATH: &str = "/repos/arbitraryintel/Spectrum/releases/latest";
/// The only place a release link may point; anything else in the answer is ignored.
const RELEASE_URL_PREFIX: &str = "https://github.com/arbitraryintel/Spectrum/releases/";
/// The answer is a few KB of JSON; refuse to read more than this.
const MAX_BODY: usize = 1 << 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Tag as published, e.g. `v0.5.1`.
    pub tag: String,
    /// The release page (always under [`RELEASE_URL_PREFIX`]).
    pub url: String,
}

#[derive(Clone, Debug)]
pub enum Outcome {
    /// A newer release exists.
    Newer(Release),
    /// This is the newest (the tag GitHub reported).
    Current(String),
    Failed(String),
}

/// Compare `current` (this exe's version) with the latest release on GitHub. Blocks; call from a thread.
pub fn check(current: &str) -> Outcome {
    match fetch_latest().and_then(|body| parse_release(&body)) {
        Ok(r) => match (parse_version(&r.tag), parse_version(current)) {
            (Some(latest), Some(cur)) if latest > cur => Outcome::Newer(r),
            (Some(_), Some(_)) => Outcome::Current(r.tag),
            _ => Outcome::Failed(format!("cannot compare versions '{}' and '{current}'", r.tag)),
        },
        Err(e) => Outcome::Failed(e),
    }
}

/// `v1.2.3` / `1.2.3` / `1.2` to numbers; None for anything else (pre-release suffixes included, so an
/// unusual tag is reported as a failure rather than guessed at).
pub fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let mut it = s.split('.');
    let mut next = |required: bool| -> Option<u32> {
        match it.next() {
            Some(p) if !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok(),
            Some(_) => None,
            None if required => None,
            None => Some(0),
        }
    };
    let v = (next(true)?, next(false)?, next(false)?);
    it.next().is_none().then_some(v)
}

/// The value of the first `"key": "value"` string pair in `json` for which `accept` holds. Enough for the
/// flat fields we need from GitHub's answer; escapes inside the value make it rejected, not mangled.
fn json_string(json: &str, key: &str, accept: impl Fn(&str) -> bool) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut from = 0;
    while let Some(i) = json[from..].find(&needle) {
        let rest = json[from + i + needle.len()..].trim_start();
        from += i + needle.len();
        let Some(rest) = rest.strip_prefix(':') else { continue };
        let Some(rest) = rest.trim_start().strip_prefix('"') else { continue };
        let Some(end) = rest.find('"') else { continue };
        let v = &rest[..end];
        if !v.contains('\\') && accept(v) {
            return Some(v.to_string());
        }
    }
    None
}

fn parse_release(body: &str) -> Result<Release, String> {
    let tag = json_string(body, "tag_name", |t| t.len() <= 40 && t.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)))
        .ok_or("no release found")?;
    let url = json_string(body, "html_url", |u| u.starts_with(RELEASE_URL_PREFIX) && !u.chars().any(|c| c.is_control() || c == ' '))
        .unwrap_or_else(|| format!("{RELEASE_URL_PREFIX}tag/{tag}"));
    Ok(Release { tag, url })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Closes a WinHTTP handle when dropped.
struct Handle(*mut std::ffi::c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn fetch_latest() -> Result<String, String> {
    unsafe {
        let session = Handle(WinHttpOpen(wide("Spectrum").as_ptr(), WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if session.0.is_null() {
            return Err("cannot start the network client".into());
        }
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 10_000);
        let conn = Handle(WinHttpConnect(session.0, wide(HOST).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT as u16, 0));
        if conn.0.is_null() {
            return Err("cannot reach GitHub".into());
        }
        let req = Handle(WinHttpOpenRequest(
            conn.0,
            wide("GET").as_ptr(),
            wide(PATH).as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err("cannot build the request".into());
        }
        let headers = wide("Accept: application/vnd.github+json\r\n");
        if WinHttpSendRequest(req.0, headers.as_ptr(), u32::MAX, std::ptr::null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
            return Err("cannot reach GitHub (offline?)".into());
        }
        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut len,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err("no answer from GitHub".into());
        }
        match status {
            200 => {}
            404 => return Err("no release has been published yet".into()),
            403 | 429 => return Err("GitHub is limiting requests; try again later".into()),
            s => return Err(format!("GitHub answered {s}")),
        }
        let mut body = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut n) == 0 {
                return Err("the answer was cut off".into());
            }
            if n == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..n as usize]);
            if body.len() > MAX_BODY {
                return Err("the answer was too large".into());
            }
        }
        String::from_utf8(body).map_err(|_| "the answer was not text".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(parse_version("v0.5.0"), Some((0, 5, 0)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("2"), Some((2, 0, 0)));
        assert_eq!(parse_version("v1.2.3.4"), None);
        assert_eq!(parse_version("v1.2.3-beta"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("v..1"), None);
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert!(parse_version("0.5.1") > parse_version("0.5.0"));
        assert!(!(parse_version("0.5.0") > parse_version("v0.5.0")));
    }

    #[test]
    fn release_json_parsed() {
        let body = r#"{"url":"https://api.github.com/x","html_url":"https://github.com/arbitraryintel/Spectrum/releases/tag/v0.6.0",
            "author":{"html_url":"https://github.com/arbitraryintel"},"tag_name": "v0.6.0","name":"x"}"#;
        let r = parse_release(body).unwrap();
        assert_eq!(r.tag, "v0.6.0");
        assert_eq!(r.url, "https://github.com/arbitraryintel/Spectrum/releases/tag/v0.6.0");
    }

    /// One real request to GitHub: `cargo test -- --ignored live_check`.
    #[test]
    #[ignore]
    fn live_check() {
        match check("0.0.1") {
            Outcome::Newer(r) => assert!(r.url.starts_with(RELEASE_URL_PREFIX)),
            Outcome::Current(_) => panic!("0.0.1 cannot be the newest"),
            Outcome::Failed(e) => println!("failed (fine if offline or nothing is published yet): {e}"),
        }
    }

    #[test]
    fn foreign_links_and_odd_tags_are_not_trusted() {
        // A link outside the project's releases is ignored: the page is built from the tag instead.
        let r = parse_release(r#"{"html_url":"https://evil.example/x","tag_name":"v1.0.0"}"#).unwrap();
        assert_eq!(r.url, "https://github.com/arbitraryintel/Spectrum/releases/tag/v1.0.0");
        // A tag with markup or spaces is not accepted at all.
        assert!(parse_release(r#"{"tag_name":"v1 && calc"}"#).is_err());
        assert!(parse_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_release("").is_err());
    }
}
