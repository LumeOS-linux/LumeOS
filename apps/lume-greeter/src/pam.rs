// SPDX-License-Identifier: GPL-3.0-only
//! Safe Linux-PAM (`libpam.so.0`) FFI wrapper for session lock authentication.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{Ordering, compiler_fence};

/// Candidate PAM service names tried in order when unlocking a session.
pub const DEFAULT_PAM_SERVICES: &[&str] = &["login", "system-auth", "su"];

// Linux-PAM return codes (from <security/_pam_types.h>)
const PAM_SUCCESS: c_int = 0;
const PAM_OPEN_ERR: c_int = 1;
const PAM_SYMBOL_ERR: c_int = 2;
const PAM_SERVICE_ERR: c_int = 3;
const PAM_BUF_ERR: c_int = 5;
const PAM_PERM_DENIED: c_int = 6;
const PAM_AUTH_ERR: c_int = 7;
const PAM_USER_UNKNOWN: c_int = 10;
const PAM_MAXTRIES: c_int = 11;
const PAM_NEW_AUTHTOK_REQD: c_int = 12;
const PAM_ACCT_EXPIRED: c_int = 13;
const PAM_CONV_ERR: c_int = 19;
const PAM_AUTHTOK_EXPIRED: c_int = 27;
const PAM_MODULE_UNKNOWN: c_int = 28;

// Linux-PAM flags & conversation message styles
const PAM_PROMPT_ECHO_OFF: c_int = 1;
const PAM_PROMPT_ECHO_ON: c_int = 2;
const PAM_ERROR_MSG: c_int = 3;
const PAM_TEXT_INFO: c_int = 4;

#[repr(C)]
struct PamHandle {
    _private: [u8; 0],
}

#[repr(C)]
struct PamMessage {
    msg_style: c_int,
    msg: *const c_char,
}

#[repr(C)]
struct PamResponse {
    resp: *mut c_char,
    resp_retcode: c_int,
}

type PamConvFn = unsafe extern "C" fn(
    num_msg: c_int,
    msg: *const *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int;

#[repr(C)]
struct PamConv {
    conv: Option<PamConvFn>,
    appdata_ptr: *mut c_void,
}

// The runtime soname, verbatim: links where only libpam.so.0 is installed
// (no -dev package with the libpam.so symlink, like the build machines).
#[link(name = "libpam.so.0", kind = "dylib", modifiers = "+verbatim")]
unsafe extern "C" {
    fn pam_start(
        service_name: *const c_char,
        user: *const c_char,
        pam_conversation: *const PamConv,
        pamh: *mut *mut PamHandle,
    ) -> c_int;

    fn pam_authenticate(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_acct_mgmt(pamh: *mut PamHandle, flags: c_int) -> c_int;
    fn pam_end(pamh: *mut PamHandle, pam_status: c_int) -> c_int;
    fn pam_strerror(pamh: *mut PamHandle, errnum: c_int) -> *const c_char;
}

/// Password holder that zeroes its memory on drop.
struct SecretBuffer {
    bytes: Vec<u8>,
}

impl SecretBuffer {
    fn new(password: &str) -> Result<Self, String> {
        if password.as_bytes().contains(&0) {
            return Err("Password contains an invalid NUL byte".to_string());
        }
        Ok(Self {
            bytes: password.as_bytes().to_vec(),
        })
    }

    /// Allocates a C `malloc` NUL-terminated copy owned by Linux-PAM (freed via `free()`).
    unsafe fn alloc_c_copy(&self) -> *mut c_char {
        let len = self.bytes.len();
        let buf = unsafe { libc::malloc(len + 1) } as *mut u8;
        if buf.is_null() {
            return ptr::null_mut();
        }
        if len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(self.bytes.as_ptr(), buf, len);
            }
        }
        unsafe {
            *buf.add(len) = 0;
        }
        buf as *mut c_char
    }
}

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        for byte in &mut self.bytes {
            unsafe {
                ptr::write_volatile(byte, 0);
            }
        }
        compiler_fence(Ordering::SeqCst);
    }
}

/// What the conversation callback works with: the password, and the texts
/// the modules show (`PAM_ERROR_MSG` / `PAM_TEXT_INFO`, like pam_faillock's
/// "The account is locked due to 3 failed logins.").
struct Conversation {
    secret: SecretBuffer,
    messages: Vec<String>,
}

/// PAM conversation callback: the password goes only to echo-off prompts;
/// an echo-on prompt (a user name, a one-time code) is something this
/// screen cannot answer, so the conversation fails instead of leaking the
/// password into it. Error and info texts are kept for the screen.
unsafe extern "C" fn pam_conv_callback(
    num_msg: c_int,
    msg: *const *const PamMessage,
    resp: *mut *mut PamResponse,
    appdata_ptr: *mut c_void,
) -> c_int {
    if num_msg <= 0 || msg.is_null() || resp.is_null() || appdata_ptr.is_null() {
        return PAM_CONV_ERR;
    }

    let count = num_msg as usize;
    let conv = unsafe { &mut *(appdata_ptr as *mut Conversation) };

    let responses = unsafe { libc::calloc(count, std::mem::size_of::<PamResponse>()) } as *mut PamResponse;
    if responses.is_null() {
        return PAM_BUF_ERR;
    }

    for i in 0..count {
        let message_ptr = unsafe { *msg.add(i) };
        if message_ptr.is_null() {
            unsafe { free_responses(responses, i) };
            return PAM_CONV_ERR;
        }
        let style = unsafe { (*message_ptr).msg_style };
        match style {
            PAM_PROMPT_ECHO_OFF => {
                let copy = unsafe { conv.secret.alloc_c_copy() };
                if copy.is_null() {
                    unsafe { free_responses(responses, i) };
                    return PAM_BUF_ERR;
                }
                unsafe {
                    (*responses.add(i)).resp = copy;
                    (*responses.add(i)).resp_retcode = 0;
                }
            }
            PAM_ERROR_MSG | PAM_TEXT_INFO => {
                let text = unsafe { (*message_ptr).msg };
                if !text.is_null() {
                    let text = unsafe { CStr::from_ptr(text) }.to_string_lossy().trim().to_string();
                    if !text.is_empty() {
                        conv.messages.push(text);
                    }
                }
                unsafe {
                    (*responses.add(i)).resp = ptr::null_mut();
                    (*responses.add(i)).resp_retcode = 0;
                }
            }
            _ => {
                unsafe { free_responses(responses, i) };
                return PAM_CONV_ERR;
            }
        }
    }

    unsafe {
        *resp = responses;
    }
    PAM_SUCCESS
}

/// Zeroes a NUL-terminated C string in place (a password copy) before it
/// goes back to the allocator.
unsafe fn scrub_c_string(s: *mut c_char) {
    if s.is_null() {
        return;
    }
    let len = unsafe { libc::strlen(s) };
    for k in 0..len {
        unsafe { ptr::write_volatile(s.add(k), 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

unsafe fn free_responses(responses: *mut PamResponse, allocated: usize) {
    for j in 0..allocated {
        let ptr_resp = unsafe { (*responses.add(j)).resp };
        if !ptr_resp.is_null() {
            unsafe {
                scrub_c_string(ptr_resp);
                libc::free(ptr_resp as *mut c_void);
            }
        }
    }
    unsafe { libc::free(responses as *mut c_void) };
}

fn is_service_unavailable(code: c_int) -> bool {
    matches!(
        code,
        PAM_OPEN_ERR | PAM_SYMBOL_ERR | PAM_SERVICE_ERR | PAM_MODULE_UNKNOWN
    )
}

fn humanize_pam_error(pamh: *mut PamHandle, code: c_int) -> String {
    match code {
        PAM_AUTH_ERR | PAM_USER_UNKNOWN => "Incorrect password".to_string(),
        PAM_MAXTRIES => "Too many failed attempts".to_string(),
        PAM_PERM_DENIED => "Permission denied".to_string(),
        PAM_ACCT_EXPIRED => "Account has expired".to_string(),
        PAM_NEW_AUTHTOK_REQD | PAM_AUTHTOK_EXPIRED => "Password change required".to_string(),
        _ => {
            let msg = unsafe {
                let raw = pam_strerror(pamh, code);
                if raw.is_null() {
                    format!("PAM error ({code})")
                } else {
                    CStr::from_ptr(raw).to_string_lossy().into_owned()
                }
            };
            msg
        }
    }
}

/// Picks PAM service names to try, preferring ones that exist in `/etc/pam.d`.
pub fn select_pam_services(candidates: &[&str], pam_dir: &Path) -> Vec<String> {
    let mut existing = Vec::new();
    let mut fallback = Vec::new();
    for &svc in candidates {
        if pam_dir.join(svc).is_file() {
            existing.push(svc.to_string());
        } else {
            fallback.push(svc.to_string());
        }
    }
    if existing.is_empty() {
        fallback
    } else {
        existing
    }
}

/// Synchronously authenticates `username` with `password` via `libpam.so.0`.
///
/// Must be called from a blocking thread (`tokio::task::spawn_blocking`) so PAM
/// fail-delays never stall the UI event loop.
pub fn authenticate(username: &str, password: &str) -> Result<(), String> {
    let services = select_pam_services(DEFAULT_PAM_SERVICES, Path::new("/etc/pam.d"));
    let refs: Vec<&str> = services.iter().map(String::as_str).collect();
    authenticate_with_services(username, password, &refs)
}

/// Authenticates against an explicit list of PAM service names.
pub fn authenticate_with_services(
    username: &str,
    password: &str,
    services: &[&str],
) -> Result<(), String> {
    if username.trim().is_empty() {
        return Err("Username cannot be empty".to_string());
    }
    let c_user = CString::new(username).map_err(|_| "Username contains an invalid NUL byte".to_string())?;
    let mut conversation = Conversation { secret: SecretBuffer::new(password)?, messages: Vec::new() };

    let mut last_err = "No PAM service available".to_string();

    for &service in services {
        let Ok(c_service) = CString::new(service) else {
            continue;
        };

        conversation.messages.clear();
        let conv = PamConv {
            conv: Some(pam_conv_callback),
            appdata_ptr: (&mut conversation as *mut Conversation) as *mut c_void,
        };

        let mut pamh: *mut PamHandle = ptr::null_mut();
        let start_rc = unsafe { pam_start(c_service.as_ptr(), c_user.as_ptr(), &conv, &mut pamh) };
        if start_rc != PAM_SUCCESS || pamh.is_null() {
            last_err = humanize_pam_error(pamh, start_rc);
            if !pamh.is_null() {
                unsafe {
                    pam_end(pamh, start_rc);
                }
            }
            if is_service_unavailable(start_rc) {
                continue;
            }
            return Err(last_err);
        }

        // Not PAM_SILENT: the modules' messages (pam_faillock's lockout
        // notice) reach the conversation and then the screen.
        let auth_rc = unsafe { pam_authenticate(pamh, 0) };
        // The account must be valid too (expired, locked, denied): only
        // PAM_SUCCESS from both unlocks.
        let final_rc = if auth_rc == PAM_SUCCESS { unsafe { pam_acct_mgmt(pamh, 0) } } else { auth_rc };

        let err_text = if final_rc == PAM_SUCCESS {
            None
        } else if !conversation.messages.is_empty() {
            Some(conversation.messages.join(" "))
        } else {
            Some(humanize_pam_error(pamh, final_rc))
        };

        unsafe {
            pam_end(pamh, final_rc);
        }

        if final_rc == PAM_SUCCESS {
            return Ok(());
        }

        last_err = err_text.unwrap_or_else(|| "Authentication failed".to_string());
        if !is_service_unavailable(final_rc) {
            return Err(last_err);
        }
    }

    Err(last_err)
}

/// Runs PAM authentication on Tokio's blocking pool so rendering remains 120 FPS.
pub async fn authenticate_async(username: String, password: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || authenticate(&username, &password))
        .await
        .map_err(|e| format!("Authentication worker failed: {e}"))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pam_c_abi_layouts_are_valid() {
        assert_eq!(
            std::mem::size_of::<PamMessage>(),
            std::mem::size_of::<c_int>() + std::mem::size_of::<*const c_char>() + {
                // Account for alignment padding on 64-bit platforms
                let align = std::mem::align_of::<*const c_char>();
                let rem = std::mem::size_of::<c_int>() % align;
                if rem == 0 { 0 } else { align - rem }
            }
        );
        assert!(std::mem::size_of::<PamResponse>() >= std::mem::size_of::<*mut c_char>());
        assert_eq!(
            std::mem::size_of::<PamConv>(),
            2 * std::mem::size_of::<*mut c_void>()
        );
    }

    #[test]
    fn secret_buffer_rejects_nul_bytes_and_copies_c_string() {
        assert!(SecretBuffer::new("bad\0pass").is_err());

        let secret = SecretBuffer::new("tahoe-123").expect("valid secret");
        unsafe {
            let ptr = secret.alloc_c_copy();
            assert!(!ptr.is_null());
            let roundtrip = CStr::from_ptr(ptr).to_str().expect("utf8");
            assert_eq!(roundtrip, "tahoe-123");
            libc::free(ptr as *mut c_void);
        }
    }

    #[test]
    fn select_pam_services_prefers_existing_files() {
        let dir = std::env::temp_dir().join(format!(
            "lume-greeter-pam-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join("system-auth"), "auth required pam_unix.so\n");

        let selected = select_pam_services(&["login", "system-auth", "su"], &dir);
        assert_eq!(selected, vec!["system-auth".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_empty_username_before_calling_pam() {
        let err = authenticate_with_services("  ", "pw", &["login"]).unwrap_err();
        assert!(err.contains("empty"));
    }

    fn conversation(pw: &str) -> Conversation {
        Conversation { secret: SecretBuffer::new(pw).unwrap(), messages: Vec::new() }
    }

    #[test]
    fn echo_on_prompts_never_get_the_password() {
        let mut conv = conversation("hunter2");
        let m = PamMessage { msg_style: PAM_PROMPT_ECHO_ON, msg: c"Login:".as_ptr() };
        let msgs: [*const PamMessage; 1] = [&m];
        let mut resp_ptr: *mut PamResponse = ptr::null_mut();
        let rc = unsafe { pam_conv_callback(1, msgs.as_ptr(), &mut resp_ptr, (&mut conv as *mut Conversation) as *mut c_void) };
        assert_eq!(rc, PAM_CONV_ERR);
        assert!(resp_ptr.is_null());
    }

    #[test]
    fn module_messages_are_kept_for_the_screen() {
        let mut conv = conversation("hunter2");
        let m1 = PamMessage { msg_style: PAM_ERROR_MSG, msg: c"The account is locked due to 3 failed logins.".as_ptr() };
        let m2 = PamMessage { msg_style: PAM_TEXT_INFO, msg: c"(10 minutes left to unlock)".as_ptr() };
        let msgs: [*const PamMessage; 2] = [&m1, &m2];
        let mut resp_ptr: *mut PamResponse = ptr::null_mut();
        let rc = unsafe { pam_conv_callback(2, msgs.as_ptr(), &mut resp_ptr, (&mut conv as *mut Conversation) as *mut c_void) };
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(conv.messages, ["The account is locked due to 3 failed logins.", "(10 minutes left to unlock)"]);
        unsafe { free_responses(resp_ptr, 2) };
    }

    #[test]
    fn response_copies_are_zeroed_before_free() {
        let secret = SecretBuffer::new("hunter2").unwrap();
        unsafe {
            let p = secret.alloc_c_copy();
            scrub_c_string(p);
            assert!((0..7).all(|k| *p.add(k) == 0));
            libc::free(p as *mut c_void);
        }
    }

    #[test]
    fn conv_callback_handles_prompt_and_info_messages() {
        let mut conv = conversation("hunter2");
        let m1 = PamMessage {
            msg_style: PAM_TEXT_INFO,
            msg: c"Banner".as_ptr(),
        };
        let m2 = PamMessage {
            msg_style: PAM_PROMPT_ECHO_OFF,
            msg: c"Password:".as_ptr(),
        };
        let msgs: [*const PamMessage; 2] = [&m1, &m2];
        let mut resp_ptr: *mut PamResponse = ptr::null_mut();

        let rc = unsafe {
            pam_conv_callback(
                2,
                msgs.as_ptr(),
                &mut resp_ptr,
                (&mut conv as *mut Conversation) as *mut c_void,
            )
        };
        assert_eq!(rc, PAM_SUCCESS);
        assert_eq!(conv.messages, ["Banner"]);
        assert!(!resp_ptr.is_null());

        unsafe {
            assert!((*resp_ptr.add(0)).resp.is_null());
            let pw_ptr = (*resp_ptr.add(1)).resp;
            assert!(!pw_ptr.is_null());
            assert_eq!(CStr::from_ptr(pw_ptr).to_str().unwrap(), "hunter2");
            free_responses(resp_ptr, 2);
        }
    }
}
