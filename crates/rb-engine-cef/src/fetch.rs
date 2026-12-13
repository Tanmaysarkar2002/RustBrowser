//! Fetch a small file over Chromium's network stack (the browser's proxy
//! settings, certificate checks and HTTP cache), for Ferro's own use: the
//! ad-blocking filter lists. Not for page content.

use cef::*;
use std::sync::{Arc, Mutex};
use tracing::debug;

/// Largest body accepted; a bigger response fails.
pub const MAX_FETCH_BYTES: usize = 32 * 1024 * 1024;

type Done = Box<dyn FnOnce(Result<Vec<u8>, String>) + Send>;

/// The body so far and the callback, shared with the client CEF holds.
struct Pending {
    body: Vec<u8>,
    too_big: bool,
    done: Option<Done>,
}

/// GET `url` in the global request context, then call `done` on the UI
/// thread with the body (only for HTTP 200) or why it failed. Call it on
/// the UI thread of the browser process. False if CEF refused to start it
/// (`done` is then never called).
pub fn fetch(url: &str, done: impl FnOnce(Result<Vec<u8>, String>) + Send + 'static) -> bool {
    let Some(mut request) = request_create() else {
        return false;
    };
    request.set_url(Some(&CefString::from(url)));
    request.set_method(Some(&CefString::from("GET")));
    // Without UR_FLAG_ALLOW_STORED_CREDENTIALS no cookies are sent or saved:
    // the fetch is anonymous.
    let flags = sys::cef_urlrequest_flags_t::UR_FLAG_DISABLE_CACHE.0
        | sys::cef_urlrequest_flags_t::UR_FLAG_NO_RETRY_ON_5XX.0;
    // The flags are `u32` on Linux and macOS but already `i32` on Windows.
    #[allow(clippy::useless_conversion)]
    request.set_flags(i32::try_from(flags).unwrap_or_default());
    let pending = Arc::new(Mutex::new(Pending {
        body: Vec::new(),
        too_big: false,
        done: Some(Box::new(done)),
    }));
    let mut client = FetchClient::new(pending);
    urlrequest_create(Some(&mut request), Some(&mut client), None).is_some()
}

/// Append the bytes CEF passes to `on_download_data` to `out`.
#[allow(unsafe_code)]
fn copy_received(data: *const u8, len: usize, out: &mut Vec<u8>) {
    if data.is_null() || len == 0 {
        return;
    }
    // SAFETY: CEF guarantees `data` points to `len` readable bytes for the
    // duration of `on_download_data`, and they are copied before it returns.
    out.extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
}

wrap_urlrequest_client! {
    struct FetchClient {
        pending: Arc<Mutex<Pending>>,
    }

    impl UrlrequestClient {
        fn on_download_data(&self, _request: Option<&mut Urlrequest>, data: *const u8, data_length: usize) {
            let Ok(mut p) = self.pending.lock() else { return };
            if p.too_big || p.body.len() + data_length > MAX_FETCH_BYTES {
                p.too_big = true;
                p.body = Vec::new();
            } else {
                copy_received(data, data_length, &mut p.body);
            }
        }

        fn on_request_complete(&self, request: Option<&mut Urlrequest>) {
            let Ok(mut p) = self.pending.lock() else { return };
            let Some(done) = p.done.take() else { return };
            let result = match request {
                None => Err("no request".to_owned()),
                Some(r) if r.request_status() != UrlrequestStatus::SUCCESS => {
                    Err(format!("network error {}", r.request_error().get_raw()))
                }
                Some(r) => {
                    let status = r.response().map_or(0, |resp| resp.status());
                    if p.too_big {
                        Err(format!("larger than {MAX_FETCH_BYTES} bytes"))
                    } else if status != 200 {
                        Err(format!("HTTP {status}"))
                    } else {
                        Ok(std::mem::take(&mut p.body))
                    }
                }
            };
            drop(p);
            debug!(ok = result.is_ok(), "fetch finished");
            done(result);
        }
    }
}
