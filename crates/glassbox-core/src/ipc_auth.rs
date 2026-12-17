//! Identity checks for the IPC endpoint.
//!
//! The IPC endpoint name is predictable, so another local user could create it before the app
//! does and collect everything producers send (prompts, file contents, shell output). This module
//! supplies the OS-level pieces [`crate::ipc`] uses to rule that out:
//!
//! * Windows: the current user's SID (used in the pipe name and in the pipe's security
//!   descriptor) and the owner SID of a connected pipe, so a client only talks to a pipe created by
//!   its own user.
//! * Unix: the effective uid, compared with the peer credentials of every connection, and the
//!   private (0700, owner-checked) socket directory.
//!
//! Apart from `launch` (which keeps the standard handles out of a detached child on Windows),
//! it is the only module in the crate that calls OS APIs directly. Every `unsafe` block is small
//! and states why it is sound.

#![allow(unsafe_code)]

#[cfg(windows)]
pub(crate) use windows_impl::{current_user_sid, owner_only_security_descriptor, verify_server};

#[cfg(unix)]
pub(crate) use unix_impl::{current_uid, ensure_private_dir, verify_peer};

use std::io;

/// Error for an endpoint (or peer) that belongs to another user.
pub(crate) fn foreign_endpoint(detail: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("GlassBox IPC endpoint belongs to another user ({detail})"),
    )
}

#[cfg(windows)]
mod windows_impl {
    use std::io;
    use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle};
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    use interprocess::local_socket::Stream;
    use interprocess::os::windows::security_descriptor::SecurityDescriptor;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_KERNEL_OBJECT,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// String form (`S-1-5-21-…`) of the SID of the user this process runs as. Cached.
    pub(crate) fn current_user_sid() -> io::Result<&'static str> {
        static SID: OnceLock<Option<String>> = OnceLock::new();
        SID.get_or_init(|| query_current_user_sid().ok())
            .as_deref()
            .ok_or_else(|| io::Error::other("could not determine the current user's SID"))
    }

    fn query_current_user_sid() -> io::Result<String> {
        let mut token: HANDLE = null_mut();
        // SAFETY: GetCurrentProcess returns a pseudo-handle that is always valid and needs no
        // closing; `token` is a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let result = token_user_sid(token);
        // SAFETY: `token` was opened above and is closed exactly once.
        unsafe { CloseHandle(token) };
        result
    }

    fn token_user_sid(token: HANDLE) -> io::Result<String> {
        let mut len: u32 = 0;
        // SAFETY: querying the required size with a null buffer and zero length is the documented
        // pattern; the call only writes `len`.
        unsafe { GetTokenInformation(token, TokenUser, null_mut(), 0, &raw mut len) };
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        // A u64 buffer keeps the TOKEN_USER header pointer-aligned.
        let mut buf = vec![0u64; (len as usize).div_ceil(8)];
        // SAFETY: `buf` is writable for at least `len` bytes and 8-byte aligned.
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &raw mut len)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: on success the buffer starts with a TOKEN_USER whose SID points into `buf`,
        // which outlives this read and the conversion below.
        let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        sid_to_string(sid)
    }

    fn sid_to_string(sid: PSID) -> io::Result<String> {
        let mut wide: windows_sys::core::PWSTR = null_mut();
        // SAFETY: `sid` is a valid SID for the duration of the call; on success `wide` receives a
        // LocalAlloc'd, NUL-terminated UTF-16 string.
        if unsafe { ConvertSidToStringSidW(sid, &raw mut wide) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `wide` is the valid NUL-terminated string returned above.
        let s = unsafe { widestring::U16CStr::from_ptr_str(wide) }.to_string_lossy();
        // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc, freed exactly once.
        unsafe { LocalFree(wide.cast()) };
        Ok(s)
    }

    /// String SID of the owner of the kernel object behind `handle`.
    fn handle_owner_sid(handle: BorrowedHandle<'_>) -> io::Result<String> {
        let mut owner: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `handle` is open for the duration of the borrow; the out pointers are valid and
        // the unused ones are null, as the API allows.
        let rc = unsafe {
            GetSecurityInfo(
                handle.as_raw_handle(),
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &raw mut owner,
                null_mut(),
                null_mut(),
                null_mut(),
                &raw mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(io::Error::from_raw_os_error(rc.cast_signed()));
        }
        let result = if owner.is_null() {
            Err(io::Error::other("pipe has no owner"))
        } else {
            sid_to_string(owner)
        };
        // SAFETY: `sd` was LocalAlloc'd by GetSecurityInfo; `owner` points into it and is no
        // longer used. Freed exactly once.
        unsafe { LocalFree(sd.cast()) };
        result
    }

    /// Fails unless the pipe `stream` is connected to was created by the current user.
    ///
    /// The app creates its pipe with an explicit owner (see [`owner_only_security_descriptor`]).
    /// Another (non-administrator) user cannot create a pipe owned by someone else, so a squatted
    /// pipe always shows the squatter as owner.
    pub(crate) fn verify_server(stream: &Stream) -> io::Result<()> {
        let Stream::NamedPipe(pipe) = stream;
        let owner = handle_owner_sid(pipe.inner().as_handle())?;
        let me = current_user_sid()?;
        if owner == me {
            Ok(())
        } else {
            Err(super::foreign_endpoint(&format!("pipe owner {owner}")))
        }
    }

    /// A security descriptor owned by the current user that grants access only to that user and
    /// SYSTEM (no inherited or default entries).
    pub(crate) fn owner_only_security_descriptor() -> io::Result<SecurityDescriptor> {
        let sid = current_user_sid()?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
        let wide = widestring::U16CString::from_str(&sddl).map_err(io::Error::other)?;
        SecurityDescriptor::deserialize(&wide)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn current_sid_looks_like_a_sid() {
            let sid = current_user_sid().expect("sid");
            assert!(sid.starts_with("S-1-"), "{sid}");
            assert!(owner_only_security_descriptor().is_ok());
        }
    }
}

#[cfg(unix)]
mod unix_impl {
    use std::io;
    use std::path::Path;

    use interprocess::local_socket::{Stream, traits::StreamCommon};

    /// Effective uid of this process.
    pub(crate) fn current_uid() -> libc::uid_t {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    /// Fails unless the other end of `stream` runs as the same effective uid.
    pub(crate) fn verify_peer(stream: &Stream) -> io::Result<()> {
        let creds = stream.peer_creds()?;
        match creds.euid() {
            Some(uid) if uid == current_uid() => Ok(()),
            Some(uid) => Err(super::foreign_endpoint(&format!("peer uid {uid}"))),
            None => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "peer credentials are unavailable on this platform",
            )),
        }
    }

    /// Creates `dir` with mode 0700 if needed and checks that it is a real directory owned by the
    /// current user and not accessible to anyone else (tightening the mode if only that is wrong).
    pub(crate) fn ensure_private_dir(dir: &Path) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if !meta.file_type().is_dir() {
            return Err(super::foreign_endpoint(&format!(
                "{} is not a directory",
                dir.display()
            )));
        }
        if meta.uid() != current_uid() {
            return Err(super::foreign_endpoint(&format!(
                "{} is owned by uid {}",
                dir.display(),
                meta.uid()
            )));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}
