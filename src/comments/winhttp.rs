//! Synchronous WinHTTP, called only by the two background workers.
use super::{Failure, MAX_RESPONSE, Request, Response};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, HRESULT, PCWSTR, w};

struct Handle(*mut c_void);

impl Handle {
    fn take(raw: *mut c_void) -> Result<Self, Failure> {
        if raw.is_null() {
            Err(classify(Error::from_thread()))
        } else {
            Ok(Self(raw))
        }
    }

    fn option(&self, name: u32, value: u32) -> Result<(), Failure> {
        // WinHTTP reads the DWORD synchronously.
        unsafe { WinHttpSetOption(Some(self.0), name, Some(&value.to_ne_bytes())) }
            .map_err(classify)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn classify(err: Error) -> Failure {
    if err.code() == HRESULT::from(windows::core::WIN32_ERROR(ERROR_WINHTTP_TIMEOUT)) {
        Failure::Timeout
    } else {
        Failure::Network
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub fn send(req: Request<'_>) -> Response {
    exchange(req, Endpoint::Guest)
}

enum Endpoint {
    Guest,
    #[cfg(test)]
    Loopback(u16),
}

fn exchange(req: Request<'_>, endpoint: Endpoint) -> Response {
    let started = Instant::now();
    let (host, port, flags, proxy) = match endpoint {
        Endpoint::Guest => (
            wide(req.host),
            443,
            WINHTTP_FLAG_SECURE,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
        ),
        #[cfg(test)]
        Endpoint::Loopback(port) => (
            wide("127.0.0.1"),
            port,
            WINHTTP_OPEN_REQUEST_FLAGS(0),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
        ),
    };
    let path = wide(req.path);
    let mut headers = String::from(
        "Accept: application/json\r\nX-Frontend-Id: 6\r\nX-Frontend-Version: 0\r\nX-Niconico-Language: ja-jp\r\n",
    );
    let verb = if req.post.is_some() {
        headers.push_str("Content-Type: text/plain;charset=UTF-8\r\n");
        w!("POST")
    } else {
        w!("GET")
    };
    let headers: Vec<u16> = headers.encode_utf16().collect();
    let size = req.post.map_or(0, |p| p.len() as u32);

    // No shared sessions, cookies, automatic credentials or redirect targets.
    // The body lives through ReceiveResponse, even on the POST path.
    unsafe {
        let session = Handle::take(WinHttpOpen(
            w!("niconeon-rs/0.1 (+https://github.com/sh4869221b/niconeon-rs)"),
            proxy,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 8000).map_err(classify)?;
        let connection = Handle::take(WinHttpConnect(session.0, PCWSTR(host.as_ptr()), port, 0))?;
        let request = Handle::take(WinHttpOpenRequest(
            connection.0,
            verb,
            PCWSTR(path.as_ptr()),
            None,
            None,
            null(),
            flags,
        ))?;
        request.option(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS,
        )?;
        request.option(
            WINHTTP_OPTION_DECOMPRESSION,
            WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
        )?;
        WinHttpSendRequest(
            request.0,
            Some(&headers),
            req.post.map(|p| p.as_ptr().cast()),
            size,
            size,
            0,
        )
        .map_err(classify)?;
        WinHttpReceiveResponse(request.0, null_mut()).map_err(classify)?;
        let mut status = 0u32;
        let mut len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some((&raw mut status).cast()),
            &mut len,
            null_mut(),
        )
        .map_err(classify)?;
        if status != 200 {
            return Ok((status, Vec::new()));
        }

        let mut buf = [0u8; 16 * 1024];
        let mut bytes = Vec::new();
        loop {
            if started.elapsed() > Duration::from_secs(20) {
                return Err(Failure::Timeout);
            }
            let mut read = 0;
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut read,
            )
            .map_err(classify)?;
            if read == 0 {
                break;
            }
            if bytes.len() + read as usize > MAX_RESPONSE {
                return Err(Failure::TooLarge);
            }
            bytes.extend_from_slice(&buf[..read as usize]);
        }
        Ok((status, bytes))
    }
}

#[cfg(test)]
#[test]
#[ignore = "manual one-video guest check, never used by CI"]
fn public_guest_sm9() {
    use super::{Transport, VideoId, fetch};
    use std::sync::{Arc, atomic::AtomicBool};
    let transport: Transport = Arc::new(|req| {
        let host = req.host;
        let response = send(req);
        if let Ok((status, _)) = response.as_ref() {
            eprintln!("{host} HTTP {status}");
        }
        response
    });
    let rows = fetch(
        &VideoId::parse("sm9").unwrap(),
        &transport,
        &AtomicBool::new(false),
    )
    .unwrap();
    eprintln!("{} comments", rows.len());
    assert!(!rows.is_empty());
}

#[cfg(test)]
mod tests;
