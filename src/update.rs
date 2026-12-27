use serde::{Deserialize, Serialize};
use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
    WINHTTP_FLAG_SECURE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const GITHUB_HOST: &str = "api.github.com";
const RELEASE_PATH: &str = "/repos/iampaulc/victus-control/releases/latest";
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

/// Parses a semver-ish string (`"v0.3.1"` or `"0.3.1"`) into `(major, minor, patch)`.
pub fn parse_semver(raw: &str) -> Option<(u32, u32, u32)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u32>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u32>().ok()?;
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
/// zero curl/PowerShell/reqwest bloat).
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
    let latest_version = release.tag_name.trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(&release.tag_name, &current_version);
    let release_url = if release.html_url.starts_with("https://") {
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

/// Opens a validated HTTPS URL in the user's default browser via `ShellExecuteW`.
pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Refused non-HTTPS URL".to_string());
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
        assert_eq!(parse_semver("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_semver("1.2.4-beta.1"), Some((1, 2, 4)));
        assert_eq!(parse_semver("invalid"), None);
        assert!(is_newer_version("v0.3.1", "0.3.0"));
        assert!(is_newer_version("1.0.0", "0.9.9"));
        assert!(!is_newer_version("v0.3.0", "0.3.0"));
        assert!(!is_newer_version("v0.2.9", "0.3.0"));
    }
}
