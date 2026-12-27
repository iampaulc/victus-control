use serde::{Deserialize, Serialize};
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const GITHUB_HOST: &str = "api.github.com";
const RELEASE_PATH: &str = "/repos/iampaulc/victus-control/releases/latest";
const ALLOWED_URL_PREFIX: &str = "https://github.com/iampaulc/victus-control/";
const DEFAULT_RELEASE_URL: &str = "https://github.com/iampaulc/victus-control/releases/latest";

#[derive(Debug, Clone, Serialize)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_url: String,
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    html_url: String,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Strict allowlist for external release URLs opened via `ShellExecuteW`.
pub fn is_allowed_release_url(url: &str) -> bool {
    url.starts_with(ALLOWED_URL_PREFIX)
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Parses a strict semver string (`"v0.5.1"` or `"0.5.1"` or `"0.5.1-beta.1"`)
/// into `(major, minor, patch)`. Strips at most one leading `'v'`/`'V'`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim();
    let no_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = no_v.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next()?.parse::<u32>().ok()?;
    let patch = parts.next()?.parse::<u32>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer_version(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

struct WinHttpHandle(*mut c_void);
impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// On-demand check against GitHub Releases API via native WinHTTP (zero background polling,
/// strict HTTP 200 check, pinned timeouts, pinned GitHub repo URL allowlist).
pub fn check_latest_release() -> Result<UpdateInfo, String> {
    let current_version = env!("CARGO_PKG_VERSION").to_string();
    let user_agent = to_wide_null(&format!("VictusControl/{current_version}"));
    let host = to_wide_null(GITHUB_HOST);
    let path = to_wide_null(RELEASE_PATH);

    let session = unsafe {
        WinHttpOpen(
            PCWSTR(user_agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            None,
            None,
            0,
        )
    };
    if session.is_null() {
        return Err("WinHttpOpen failed".to_string());
    }
    let _session = WinHttpHandle(session);
    unsafe {
        let _ = WinHttpSetTimeouts(session, 5000, 5000, 10000, 10000);
    }

    let connect = unsafe { WinHttpConnect(session, PCWSTR(host.as_ptr()), 443, 0) };
    if connect.is_null() {
        return Err("GitHub connection failed".to_string());
    }
    let _connect = WinHttpHandle(connect);

    let request = unsafe {
        WinHttpOpenRequest(
            connect,
            w!("GET"),
            PCWSTR(path.as_ptr()),
            None,
            None,
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if request.is_null() {
        return Err("WinHttpOpenRequest failed".to_string());
    }
    let _request = WinHttpHandle(request);

    let headers = to_wide_null("Accept: application/vnd.github+json\r\n");
    if unsafe {
        WinHttpSendRequest(request, Some(&headers[..headers.len() - 1]), None, 0, 0, 0)
    }
    .is_err()
    {
        return Err("Network request failed".to_string());
    }
    if unsafe { WinHttpReceiveResponse(request, std::ptr::null_mut()) }.is_err() {
        return Err("No response from GitHub".to_string());
    }

    let mut status_code: u32 = 0;
    let mut status_len = std::mem::size_of::<u32>() as u32;
    let hdr_ok = unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some(&mut status_code as *mut _ as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
    }
    .is_ok();
    if !hdr_ok || status_code != 200 {
        return Err(format!("GitHub HTTP {status_code}"));
    }

    let mut body = Vec::with_capacity(2048);
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(request, &mut avail) }.is_err() {
            return Err("Failed reading update payload".to_string());
        }
        if avail == 0 {
            break;
        }
        let chunk_len = (avail as usize).min(16 * 1024);
        let mut chunk = vec![0u8; chunk_len];
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                request,
                chunk.as_mut_ptr() as *mut c_void,
                chunk_len as u32,
                &mut read,
            )
        }
        .is_err()
        {
            return Err("Failed downloading update metadata".to_string());
        }
        if read == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..read as usize]);
        if body.len() > 256 * 1024 {
            return Err("Unexpected response size".to_string());
        }
    }

    let release: GithubRelease =
        serde_json::from_slice(&body).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let latest_version = release
        .tag_name
        .trim()
        .strip_prefix('v')
        .or_else(|| release.tag_name.trim().strip_prefix('V'))
        .unwrap_or(release.tag_name.trim())
        .to_string();
    let has_update = is_newer_version(&release.tag_name, &current_version);
    let release_url = if is_allowed_release_url(&release.html_url) {
        release.html_url
    } else {
        DEFAULT_RELEASE_URL.to_string()
    };

    Ok(UpdateInfo {
        current_version,
        latest_version,
        has_update,
        release_url,
    })
}

/// Opens a strictly allowlisted GitHub release URL in the user's default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    if !is_allowed_release_url(url) {
        return Err("Refused disallowed URL".to_string());
    }
    let wide_url = to_wide_null(url);
    let res = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide_url.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (res.0 as isize) > 32 {
        Ok(())
    } else {
        Err("Failed to open browser".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parsing_and_comparison() {
        assert_eq!(parse_semver("v0.5.1"), Some((0, 5, 1)));
        assert_eq!(parse_semver("1.2.4-beta.1"), Some((1, 2, 4)));
        assert_eq!(parse_semver("vv1.0.0"), None);
        assert_eq!(parse_semver("1.2"), None);
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("invalid"), None);
        assert!(is_newer_version("v0.10.0", "0.5.1"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.5.1", "0.5.1"));
        assert!(!is_newer_version("v0.5.0", "0.5.1"));
    }

    #[test]
    fn url_allowlist_pins_repo_and_rejects_injection() {
        assert!(is_allowed_release_url(
            "https://github.com/iampaulc/victus-control/releases/tag/v0.5.1"
        ));
        assert!(!is_allowed_release_url("https://evil.example.com/release"));
        assert!(!is_allowed_release_url(
            "https://github.com/iampaulc/victus-control/releases\nopen"
        ));
        assert!(!is_allowed_release_url(
            "http://github.com/iampaulc/victus-control/releases/latest"
        ));
    }
}
