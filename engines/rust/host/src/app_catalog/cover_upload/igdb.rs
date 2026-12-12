use super::MAX_IMAGE;
use anyhow::{ensure, Result};
use std::{
    ffi::c_void,
    io::{self, Read},
    mem::size_of_val,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_DISABLE_AUTHENTICATION,
    WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};

const ORIGIN: &str = "https://images.igdb.com";
const COVER_PATH: &str = "/igdb/image/upload/t_cover_big_2x/";

pub(super) struct ImagePath<'a>(&'a str);

impl<'a> ImagePath<'a> {
    pub(super) fn parse(url: &'a str) -> Result<Self> {
        let path = url.strip_prefix(ORIGIN).unwrap_or_default();
        let slug = path
            .strip_prefix(COVER_PATH)
            .and_then(|name| name.strip_suffix(".png"));
        ensure!(
            slug.is_some_and(|slug| (1..=128).contains(&slug.len())
                && slug
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))),
            "Only images.igdb.com is allowed"
        );
        Ok(Self(path))
    }

    pub(super) fn as_str(&self) -> &str {
        self.0
    }
}

struct Internet(*mut c_void);

impl Internet {
    fn open(handle: *mut c_void) -> Option<Self> {
        (!handle.is_null()).then(|| Self(handle))
    }

    fn option(&self, option: u32, value: u32) -> bool {
        unsafe {
            WinHttpSetOption(
                self.0,
                option,
                (&value as *const u32).cast(),
                size_of_val(&value) as u32,
            ) != 0
        }
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

struct Download<'a> {
    request: &'a Internet,
    deadline: Instant,
}

impl Read for Download<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        let mut received = 0;
        // The caller limits the body to MAX_IMAGE + 1.
        if unsafe {
            WinHttpReadData(
                self.request.0,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut received,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(received as usize)
    }
}

fn parse_response(status: u32, body: impl Read) -> Option<Vec<u8>> {
    if status != 200 {
        return None;
    }
    let mut image = Vec::new();
    body.take((MAX_IMAGE + 1) as u64)
        .read_to_end(&mut image)
        .ok()?;
    (image.len() <= MAX_IMAGE).then_some(image)
}

pub(super) fn fetch(path: ImagePath<'_>) -> Option<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let path: Vec<_> = path.as_str().encode_utf16().chain(Some(0)).collect();
    unsafe {
        let session = Internet::open(WinHttpOpen(
            windows_sys::w!("PiuLink Host"),
            WINHTTP_ACCESS_TYPE_NO_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 2000, 3000, 3000, 3000) == 0
            || !session.option(
                WINHTTP_OPTION_SECURE_PROTOCOLS,
                WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
            )
        {
            return None;
        }
        let connection = Internet::open(WinHttpConnect(
            session.0,
            windows_sys::w!("images.igdb.com"),
            443,
            0,
        ))?;
        let request = Internet::open(WinHttpOpenRequest(
            connection.0,
            windows_sys::w!("GET"),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if !request.option(
            WINHTTP_OPTION_DISABLE_FEATURE,
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION,
        ) || WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return None;
        }
        let mut status = 0u32;
        let mut size = size_of_val(&status) as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut size,
            null_mut(),
        ) == 0
        {
            return None;
        }
        parse_response(
            status,
            Download {
                request: &request,
                deadline,
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_canonical_igdb_covers() {
        let valid = concat!(
            "https://images.igdb.com",
            "/igdb/image/upload/t_cover_big_2x/abc_123.png"
        );
        assert_eq!(
            ImagePath::parse(valid).unwrap().as_str(),
            "/igdb/image/upload/t_cover_big_2x/abc_123.png"
        );
        for invalid in [
            "http://images.igdb.com/igdb/image/upload/t_cover_big_2x/abc.png",
            "https://images.igdb.com:443/igdb/image/upload/t_cover_big_2x/abc.png",
            "https://images.igdb.com@127.0.0.1/igdb/image/upload/t_cover_big_2x/abc.png",
            "https://images.igdb.com.example/igdb/image/upload/t_cover_big_2x/abc.png",
            "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/../abc.png",
            "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/%2e%2e.png",
            "https://images.igdb.com/igdb/image/upload/t_cover_big_2x/abc.png?other=1",
            "https://images.igdb.com/other/abc.png",
        ] {
            assert!(ImagePath::parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn rejects_redirects_errors_and_oversized_response() {
        assert_eq!(
            parse_response(200, b"data".as_slice()),
            Some(b"data".to_vec())
        );
        for status in [206, 301, 302, 307, 308, 404, 500] {
            assert!(parse_response(status, b"data".as_slice()).is_none());
        }
        assert_eq!(
            parse_response(200, io::repeat(0).take(MAX_IMAGE as u64))
                .unwrap()
                .len(),
            MAX_IMAGE
        );
        assert!(parse_response(200, io::repeat(0)).is_none());
    }
}
