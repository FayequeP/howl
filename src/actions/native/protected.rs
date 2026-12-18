//! Whether a program file is one only an administrator could have put there: inside the
//! real Windows or Program Files folder, read from the system rather than from the
//! path's text, and neither the file nor its folder writable by the current user without
//! administrator rights, as the access control lists say once links and junctions are
//! followed. A file only an elevated process could change was put there by an
//! administrator; one the user can change could have been planted by anything they ran.

use std::path::{Path, PathBuf};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree},
        Security::{
            AccessCheck,
            Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT},
            CreateRestrictedToken, CreateWellKnownSid, DACL_SECURITY_INFORMATION,
            DISABLE_MAX_PRIVILEGE, DuplicateToken, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION,
            OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR, PSID,
            SECURITY_MAX_SID_SIZE, SID_AND_ATTRIBUTES, SecurityImpersonation, TOKEN_DUPLICATE,
            TOKEN_QUERY, WinBuiltinAdministratorsSid,
        },
        Storage::FileSystem::{
            DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_ALL_ACCESS, FILE_APPEND_DATA,
            FILE_DELETE_CHILD, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_WRITE_DATA, WRITE_DAC, WRITE_OWNER,
        },
        System::{
            Com::CoTaskMemFree,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
        UI::Shell::{
            FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX64, FOLDERID_ProgramFilesX86,
            FOLDERID_Windows, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        },
    },
    core::{GUID, HSTRING},
};

/// `MAXIMUM_ALLOWED`: ask which rights the token has rather than for some.
const MAXIMUM_ALLOWED: u32 = 0x0200_0000;

/// Whether `program`, a drive path or a known-folder shell path such as
/// `{1AC14E77-…}\notepad.exe`, is a file in the real Windows or Program Files folder that
/// the current user cannot change, nor add to or replace in its folder. Anything that
/// cannot be checked is not.
pub fn protected(program: &str) -> bool {
    let Some(path) = expanded(program) else {
        return false;
    };
    let (Ok(file), Some(folders)) = (std::fs::canonicalize(&path), system_folders()) else {
        return false;
    };
    let Some(folder) = file.parent() else {
        return false;
    };
    file.is_file()
        && folders.iter().any(|system| within(&file, system))
        && cannot(
            &file,
            FILE_WRITE_DATA.0 | FILE_APPEND_DATA.0 | DELETE.0 | WRITE_DAC.0 | WRITE_OWNER.0,
        )
        && cannot(
            folder,
            FILE_ADD_FILE.0
                | FILE_ADD_SUBDIRECTORY.0
                | FILE_DELETE_CHILD.0
                | DELETE.0
                | WRITE_DAC.0
                | WRITE_OWNER.0,
        )
}

/// `program` as a drive path, with a leading known-folder id replaced by its folder.
fn expanded(program: &str) -> Option<PathBuf> {
    let program = program.trim().trim_matches('"');
    if let Some(rest) = program.strip_prefix('{') {
        let (id, rest) = rest.split_once('}')?;
        let id = GUID::try_from(id).ok()?;
        return Some(known_folder(&id)?.join(rest.trim_start_matches('\\')));
    }
    let bytes = program.as_bytes();
    (bytes.len() > 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\')
        .then(|| PathBuf::from(program))
}

fn known_folder(id: &GUID) -> Option<PathBuf> {
    let path = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) }.ok()?;
    let read = unsafe { path.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(path.0 as *const _)) };
    read.map(PathBuf::from)
}

/// The Windows and Program Files folders as this PC has them, links followed.
fn system_folders() -> Option<Vec<PathBuf>> {
    let folders: Vec<PathBuf> = [
        FOLDERID_Windows,
        FOLDERID_ProgramFiles,
        FOLDERID_ProgramFilesX64,
        FOLDERID_ProgramFilesX86,
    ]
    .iter()
    .filter_map(known_folder)
    .filter_map(|folder| std::fs::canonicalize(folder).ok())
    .collect();
    (!folders.is_empty()).then_some(folders)
}

fn within(file: &Path, folder: &Path) -> bool {
    let file = file.to_string_lossy().to_lowercase();
    let folder = folder.to_string_lossy().to_lowercase();
    file.strip_prefix(folder.trim_end_matches('\\'))
        .is_some_and(|rest| rest.starts_with('\\'))
}

/// Whether the current user's token is granted none of `rights` on `path`, as its access
/// control list says; `false` when that cannot be read.
fn cannot(path: &Path, rights: u32) -> bool {
    granted(path).is_some_and(|granted| granted & rights == 0)
}

/// The rights the current user's token has on `path`.
fn granted(path: &Path) -> Option<u32> {
    let text = path.to_string_lossy();
    let name = HSTRING::from(text.strip_prefix(r"\\?\").unwrap_or(&text));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let read = unsafe {
        GetNamedSecurityInfoW(
            &name,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            None,
            None,
            None,
            None,
            &mut descriptor,
        )
    };
    if read.is_err() || descriptor.0.is_null() {
        return None;
    }
    let granted = token().and_then(|token| {
        let mapping = GENERIC_MAPPING {
            GenericRead: FILE_GENERIC_READ.0,
            GenericWrite: FILE_GENERIC_WRITE.0,
            GenericExecute: FILE_GENERIC_EXECUTE.0,
            GenericAll: FILE_ALL_ACCESS.0,
        };
        let mut privileges = PRIVILEGE_SET::default();
        let mut length = size_of::<PRIVILEGE_SET>() as u32;
        let mut granted = 0;
        let mut allowed = windows::core::BOOL::default();
        let checked = unsafe {
            AccessCheck(
                descriptor,
                token,
                MAXIMUM_ALLOWED,
                &mapping,
                Some(&mut privileges),
                &mut length,
                &mut granted,
                &mut allowed,
            )
        };
        unsafe {
            let _ = CloseHandle(token);
        }
        checked
            .ok()
            .map(|()| if allowed.as_bool() { granted } else { 0 })
    });
    unsafe {
        LocalFree(Some(HLOCAL(descriptor.0)));
    }
    granted
}

/// An impersonation copy of this process's token with the Administrators group made
/// deny-only and privileges dropped: the current user without administrator rights,
/// which [`AccessCheck`] needs.
fn token() -> Option<HANDLE> {
    let mut process = HANDLE::default();
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut process,
        )
    }
    .ok()?;
    let mut sid = [0u8; SECURITY_MAX_SID_SIZE as usize];
    let mut size = sid.len() as u32;
    let administrators = PSID(sid.as_mut_ptr().cast());
    let mut limited = HANDLE::default();
    let restricted = unsafe {
        CreateWellKnownSid(
            WinBuiltinAdministratorsSid,
            None,
            Some(administrators),
            &mut size,
        )
    }
    .and_then(|()| unsafe {
        CreateRestrictedToken(
            process,
            DISABLE_MAX_PRIVILEGE,
            Some(&[SID_AND_ATTRIBUTES {
                Sid: administrators,
                Attributes: 0,
            }]),
            None,
            None,
            &mut limited,
        )
    });
    unsafe {
        let _ = CloseHandle(process);
    }
    restricted.ok()?;
    let mut copy = HANDLE::default();
    let duplicated = unsafe { DuplicateToken(limited, SecurityImpersonation, &mut copy) };
    unsafe {
        let _ = CloseHandle(limited);
    }
    duplicated.ok().map(|()| copy)
}
