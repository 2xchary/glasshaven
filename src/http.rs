//! A tiny HTTPS GET using Windows' own WinHTTP, so no extra network or TLS
//! libraries are needed.

use windows::core::{w, PCWSTR};
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
    WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// GETs https://{host}{path} and returns the body as text.
pub fn get(host: &str, path: &str) -> Option<String> {
    get_limited(host, path, 2_000_000)
}

/// GETs a full https:// link (host, path and query), allowing up to `max` bytes.
pub fn get_url(url: &str, max: usize) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let rest = rest.split('#').next().unwrap_or(rest);
    let (host, path) = match rest.find(['/', '?']) {
        Some(i) if rest.as_bytes()[i] == b'?' => (&rest[..i], format!("/{}", &rest[i..])),
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    if host.is_empty() || host.contains(':') || host.contains('@') {
        return None;
    }
    get_limited(host, &path, max)
}

fn get_limited(host: &str, path: &str, max: usize) -> Option<String> {
    unsafe {
        let session = WinHttpOpen(w!("Homebase/0.1"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 5000, 5000, 10000, 10000);
        let host_w = wide(host);
        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), 443, 0);
        let result = (|| {
            if connect.is_null() {
                return None;
            }
            let path_w = wide(path);
            let request = WinHttpOpenRequest(
                connect,
                w!("GET"),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_OPEN_REQUEST_FLAGS(WINHTTP_FLAG_SECURE.0),
            );
            if request.is_null() {
                return None;
            }
            let body = (|| {
                WinHttpSendRequest(request, None, None, 0, 0, 0).ok()?;
                WinHttpReceiveResponse(request, std::ptr::null_mut()).ok()?;
                let mut out = Vec::new();
                loop {
                    let mut available = 0u32;
                    WinHttpQueryDataAvailable(request, &mut available).ok()?;
                    if available == 0 {
                        break;
                    }
                    let mut chunk = vec![0u8; available as usize];
                    let mut read = 0u32;
                    WinHttpReadData(request, chunk.as_mut_ptr() as *mut _, available, &mut read).ok()?;
                    out.extend_from_slice(&chunk[..read as usize]);
                    if out.len() > max {
                        return None;
                    }
                }
                String::from_utf8(out).ok()
            })();
            let _ = WinHttpCloseHandle(request);
            body
        })();
        if !connect.is_null() {
            let _ = WinHttpCloseHandle(connect);
        }
        let _ = WinHttpCloseHandle(session);
        result
    }
}

/// Any HTTPS request to https://{host}{path}, with extra headers ("Name: value"
/// lines) and an optional body. Returns the status code and the body as text.
/// Nothing here is logged: headers can carry a sign-in token.
pub fn request(method: &str, host: &str, path: &str, headers: &[&str], body: Option<&[u8]>, max: usize) -> Option<(u32, String)> {
    use windows::Win32::Networking::WinHttp::{WinHttpQueryHeaders, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE};
    unsafe {
        let session = WinHttpOpen(w!("Glasshaven/0.1"), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0);
        if session.is_null() {
            return None;
        }
        let _ = WinHttpSetTimeouts(session, 5000, 5000, 10000, 10000);
        let host_w = wide(host);
        let connect = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), 443, 0);
        let result = (|| {
            if connect.is_null() {
                return None;
            }
            let path_w = wide(path);
            let method_w = wide(method);
            let request = WinHttpOpenRequest(
                connect,
                PCWSTR(method_w.as_ptr()),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_OPEN_REQUEST_FLAGS(WINHTTP_FLAG_SECURE.0),
            );
            if request.is_null() {
                return None;
            }
            let out = (|| {
                // No trailing nul: the length is passed along with it.
                let head: Vec<u16> = headers.join("\r\n").encode_utf16().collect();
                let body = body.unwrap_or(&[]);
                let len = body.len() as u32;
                let ptr = if body.is_empty() { None } else { Some(body.as_ptr() as *const core::ffi::c_void) };
                WinHttpSendRequest(request, if head.is_empty() { None } else { Some(&head) }, ptr, len, len, 0).ok()?;
                WinHttpReceiveResponse(request, std::ptr::null_mut()).ok()?;
                let mut status = 0u32;
                let mut size = 4u32;
                let mut index = 0u32;
                WinHttpQueryHeaders(
                    request,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some(&mut status as *mut u32 as *mut _),
                    &mut size,
                    &mut index,
                )
                .ok()?;
                let mut text = Vec::new();
                loop {
                    let mut available = 0u32;
                    WinHttpQueryDataAvailable(request, &mut available).ok()?;
                    if available == 0 {
                        break;
                    }
                    let mut chunk = vec![0u8; available as usize];
                    let mut read = 0u32;
                    WinHttpReadData(request, chunk.as_mut_ptr() as *mut _, available, &mut read).ok()?;
                    text.extend_from_slice(&chunk[..read as usize]);
                    if text.len() > max {
                        return None;
                    }
                }
                Some((status, String::from_utf8(text).ok()?))
            })();
            let _ = WinHttpCloseHandle(request);
            out
        })();
        if !connect.is_null() {
            let _ = WinHttpCloseHandle(connect);
        }
        let _ = WinHttpCloseHandle(session);
        result
    }
}

/// Makes text safe to put in a URL query (for the city name).
pub fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
