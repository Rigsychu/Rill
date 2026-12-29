//! Opt-in idle-sleep prevention for active transfers. The display may sleep.

use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Power::{
            PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired, PowerSetRequest,
        },
        SystemServices::POWER_REQUEST_CONTEXT_VERSION,
        Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0},
    },
};

/// A failed attempt is remembered until idle so progress updates never retry it.
#[derive(Default)]
pub struct Awake {
    request: Option<io::Result<Request>>,
}

impl Awake {
    pub fn set(&mut self, needed: bool) {
        self.set_with(needed, Request::create);
    }

    fn set_with(&mut self, needed: bool, create: impl FnOnce() -> io::Result<Request>) {
        if needed != self.request.is_some() {
            self.request = needed.then(create);
        }
    }

    /// A denied request is advisory. Transfers can continue as usual.
    pub fn error(&self) -> Option<&io::Error> {
        self.request.as_ref()?.as_ref().err()
    }
}

// Only a successfully set request reaches this type, so Drop balances exactly
// one PowerSetRequest on the transition to idle or when Awake is dropped.
struct Request(OwnedHandle);

impl Request {
    fn create() -> io::Result<Self> {
        let mut reason: Vec<u16> = "Rill is downloading files.\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: POWER_REQUEST_CONTEXT_VERSION,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: The flag selects the NUL-terminated UTF-16 buffer held through this call.
        let raw = unsafe { PowerCreateRequest(&context) };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: PowerCreateRequest returned a new handle closed by CloseHandle.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // SAFETY: The handle is still owned here, including on the error path.
        if unsafe { PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: This is the same open handle and type used by PowerSetRequest.
        // OwnedHandle closes it even if Windows already ended the request.
        unsafe { PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_requests_retry_only_after_idle() {
        let mut awake = Awake::default();
        assert!(awake.error().is_none());
        let mut attempts = 0;
        for needed in [false, true, true, true, false, false, true] {
            // Never make a real power request in the test process.
            awake.set_with(needed, || {
                attempts += 1;
                Err(io::ErrorKind::Unsupported.into())
            });
            assert_eq!(awake.error().is_some(), needed);
        }
        assert_eq!(attempts, 2);
        awake.set(false);
        assert!(awake.error().is_none());
    }
}
