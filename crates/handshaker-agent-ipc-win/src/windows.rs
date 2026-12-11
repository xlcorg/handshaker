//! Win32 named pipe: user-only DACL, remote clients rejected, owner checked
//! before any token byte is written.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr;
use std::time::{Duration, Instant};

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_PIPE_BUSY, ERROR_SUCCESS, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SE_FILE_OBJECT, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, OWNER_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER, TokenUser,
};
#[cfg(test)]
use windows_sys::Win32::Security::{
    ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, CreateWellKnownSid,
    DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, WinLocalSystemSid, WinWorldSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, MoveFileExW, WriteFile, CREATE_NEW, FILE_ATTRIBUTE_NORMAL,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::IpcWinError;

const SDDL_REVISION_1: u32 = 1;
/// How long `connect_verified` waits for a pipe instance that is not busy.
const PIPE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// `ACCESS_ALLOWED_ACE_TYPE`.
#[cfg(test)]
const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

/// One pipe instance. `connect` turns it into the accepted stream.
pub struct AgentPipeServer {
    inner: NamedPipeServer,
}

impl AgentPipeServer {
    pub fn into_inner(self) -> NamedPipeServer {
        self.inner
    }
}

/// A pipe whose owner SID matched the current user. This crate never writes to it.
pub struct AgentPipeClient {
    inner: NamedPipeClient,
}

impl AgentPipeClient {
    pub fn into_inner(self) -> NamedPipeClient {
        self.inner
    }
}

/// `first_instance` maps to `first_pipe_instance` and is set only for the first
/// instance of a profile endpoint. Every instance rejects remote clients and is
/// created with a DACL that grants access only to the current user.
pub fn create_pipe_server(
    name: impl AsRef<OsStr>,
    first_instance: bool,
) -> Result<AgentPipeServer, IpcWinError> {
    let mut security = UserOnlySecurity::for_current_user()?;
    let server = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first_instance)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(name, ptr::addr_of_mut!(security.attrs).cast())
    }?;
    Ok(AgentPipeServer { inner: server })
}

/// Connect, then compare the pipe owner's SID with the current user's SID.
/// On a mismatch or a failed read the handle is dropped before this returns,
/// so the caller cannot write a hello token.
pub async fn connect_verified(name: impl AsRef<OsStr>) -> Result<AgentPipeClient, IpcWinError> {
    // `open` is CreateFile. A busy pipe is not a place to write the hello token;
    // wait until an instance accepts, then check the owner before returning.
    let started = Instant::now();
    let client = loop {
        match ClientOptions::new().open(name.as_ref()) {
            Ok(client) => break client,
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                if started.elapsed() >= PIPE_CONNECT_TIMEOUT {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "named pipe connect timed out",
                    )
                    .into());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(err) => return Err(err.into()),
        }
    };
    match owner_matches_current_user(client.as_raw_handle() as HANDLE) {
        Ok(true) => Ok(AgentPipeClient { inner: client }),
        Ok(false) => {
            drop(client);
            Err(IpcWinError::OwnerMismatch)
        }
        Err(_) => {
            drop(client);
            Err(IpcWinError::OwnerUnreadable)
        }
    }
}

/// Write `token` to a new file that has the user-only DACL from the moment of
/// creation, then replace `path` atomically.
pub fn write_private_token_file(path: &Path, token: &[u8]) -> Result<(), IpcWinError> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path.file_name().ok_or_else(|| {
        IpcWinError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "token path has no file name",
        ))
    })?;
    let tmp = parent.join(format!(".{}.tmp", file_name.to_string_lossy()));
    let _ = std::fs::remove_file(&tmp);
    write_new_private(&tmp, token)?;
    let from = wide_path(&tmp);
    let to = wide_path(path);
    let ok = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = io::Error::last_os_error();
        let _ = std::fs::remove_file(&tmp);
        return Err(err.into());
    }
    Ok(())
}

struct UserOnlySecurity {
    sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR,
    attrs: SECURITY_ATTRIBUTES,
}

impl UserOnlySecurity {
    fn for_current_user() -> io::Result<Self> {
        let sid = current_user_sid_string()?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})");
        let wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let attrs = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        Ok(Self { sd, attrs })
    }
}

impl Drop for UserOnlySecurity {
    fn drop(&mut self) {
        if !self.sd.is_null() {
            unsafe {
                LocalFree(self.sd.cast());
            }
        }
    }
}

fn current_user_sid_string() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    unsafe {
        CloseHandle(token);
    }
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut raw = ptr::null_mut();
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut raw) };
    if converted == 0 || raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let text = unsafe {
        let mut len = 0usize;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(raw, len));
        LocalFree(raw.cast());
        text
    };
    Ok(text)
}

fn owner_matches_current_user(handle: HANDLE) -> Result<bool, ()> {
    let mut token: HANDLE = ptr::null_mut();
    let opened = unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) };
    if opened == 0 {
        return Err(());
    }
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    }
    let mut buf = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        unsafe {
            CloseHandle(token);
        }
        return Err(());
    }
    let current = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let matched = owner_matches_sid(handle, current);
    unsafe {
        CloseHandle(token);
    }
    matched
}

fn owner_matches_sid(handle: HANDLE, expected: PSID) -> Result<bool, ()> {
    for kind in [SE_KERNEL_OBJECT, SE_FILE_OBJECT] {
        let mut owner = ptr::null_mut();
        let mut sd = ptr::null_mut();
        let err = unsafe {
            GetSecurityInfo(
                handle,
                kind,
                OWNER_SECURITY_INFORMATION,
                &mut owner,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sd,
            )
        };
        if err != ERROR_SUCCESS || owner.is_null() {
            if !sd.is_null() {
                unsafe {
                    LocalFree(sd.cast());
                }
            }
            continue;
        }
        let same = unsafe { EqualSid(expected, owner) } != 0;
        unsafe {
            LocalFree(sd.cast());
        }
        return Ok(same);
    }
    Err(())
}

fn write_new_private(path: &Path, token: &[u8]) -> Result<(), IpcWinError> {
    let security = UserOnlySecurity::for_current_user()?;
    let wide = wide_path(path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            0,
            ptr::addr_of!(security.attrs),
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    let write = write_all(handle, token);
    unsafe {
        CloseHandle(handle);
    }
    write
}

fn write_all(handle: HANDLE, bytes: &[u8]) -> Result<(), IpcWinError> {
    let mut offset = 0usize;
    while offset < bytes.len() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                bytes[offset..].as_ptr().cast(),
                (bytes.len() - offset) as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::from_raw_os_error(unsafe { GetLastError() } as i32).into());
        }
        if written == 0 {
            return Err(
                io::Error::new(io::ErrorKind::WriteZero, "token write made no progress").into(),
            );
        }
        offset += written as usize;
    }
    Ok(())
}

#[cfg(test)]
fn well_known_sid(kind: i32) -> Vec<u8> {
    let mut buf = vec![0u8; 68];
    let mut len = buf.len() as u32;
    let ok = unsafe { CreateWellKnownSid(kind, ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len) };
    assert_ne!(ok, 0);
    buf.truncate(len as usize);
    buf
}

#[cfg(test)]
fn assert_owner_rejects_other_sids(server: AgentPipeServer) {
    let pipe = server.into_inner();
    let handle = pipe.as_raw_handle() as HANDLE;
    let world = well_known_sid(WinWorldSid);
    let system = well_known_sid(WinLocalSystemSid);
    assert_eq!(owner_matches_sid(handle, world.as_ptr() as PSID), Ok(false));
    assert_eq!(owner_matches_sid(handle, system.as_ptr() as PSID), Ok(false));
    assert_eq!(owner_matches_current_user(handle), Ok(true));
}

#[cfg(test)]
fn assert_dacl_is_user_only(server: AgentPipeServer) {
    let pipe = server.into_inner();
    let handle = pipe.as_raw_handle() as HANDLE;
    let world = well_known_sid(WinWorldSid);
    let mut dacl: *mut ACL = ptr::null_mut();
    let mut sd = ptr::null_mut();
    let err = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut dacl,
            ptr::null_mut(),
            &mut sd,
        )
    };
    assert_eq!(err, ERROR_SUCCESS);
    assert!(!dacl.is_null());
    let mut info = ACL_SIZE_INFORMATION {
        AceCount: 0,
        AclBytesInUse: 0,
        AclBytesFree: 0,
    };
    let ok = unsafe {
        GetAclInformation(
            dacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    };
    assert_ne!(ok, 0);
    assert!(info.AceCount >= 1);
    let mut token: HANDLE = ptr::null_mut();
    assert_ne!(
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) },
        0
    );
    let mut needed = 0u32;
    unsafe {
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    }
    let mut buf = vec![0u8; needed as usize];
    assert_ne!(
        unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), needed, &mut needed)
        },
        0
    );
    let current = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    for index in 0..info.AceCount {
        let mut ace = ptr::null_mut();
        assert_ne!(unsafe { GetAce(dacl, index, &mut ace) }, 0);
        let header = unsafe { *(ace as *const ACE_HEADER) };
        let sid = unsafe { (ace as *const u8).add(std::mem::size_of::<ACE_HEADER>() + 4) } as PSID;
        assert_eq!(unsafe { EqualSid(sid, world.as_ptr() as PSID) }, 0);
        if header.AceType == ACCESS_ALLOWED_ACE_TYPE {
            assert_ne!(unsafe { EqualSid(sid, current) }, 0);
        }
    }
    unsafe {
        CloseHandle(token);
        LocalFree(sd.cast());
    }
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_second_instance_is_not_marked_first() {
        let name = r"\\.\pipe\handshaker-agent-ipc-win-instances";
        let first = create_pipe_server(name, true).unwrap();
        let second = create_pipe_server(name, false).unwrap();
        drop(second);
        drop(first);
    }

    #[tokio::test]
    async fn a_well_known_sid_is_not_the_pipe_owner() {
        assert_owner_rejects_other_sids(
            create_pipe_server(r"\\.\pipe\handshaker-agent-ipc-win-sid", true).unwrap(),
        );
    }

    #[tokio::test]
    async fn the_pipe_dacl_allows_only_the_current_user() {
        assert_dacl_is_user_only(
            create_pipe_server(r"\\.\pipe\handshaker-agent-ipc-win-dacl", true).unwrap(),
        );
    }

    #[tokio::test]
    async fn connect_returns_only_after_the_owner_sid_matches() {
        let name = r"\\.\pipe\handshaker-agent-ipc-win-owner";
        let server = create_pipe_server(name, true).unwrap();
        let client = tokio::spawn(async move { connect_verified(name).await });
        server.into_inner().connect().await.unwrap();
        client.await.unwrap().unwrap();
    }
}
