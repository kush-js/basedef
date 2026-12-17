//! Windows security is set at creation, never after writing a secret. Keep
//! parent handles open without delete sharing while traversing or publishing.

use std::{
    fs::{File, Metadata, OpenOptions},
    io::{self, ErrorKind},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix, absolute},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, AddAccessAllowedAceEx,
        Authorization::{GetSecurityInfo, SE_FILE_OBJECT},
        CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
        GetSecurityDescriptorControl, GetTokenInformation, InitializeAcl,
        InitializeSecurityDescriptor, OBJECT_INHERIT_ACE, OWNER_SECURITY_INFORMATION, PSID,
        SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, SECURITY_MAX_SID_SIZE,
        SetSecurityDescriptorControl, SetSecurityDescriptorDacl, SetSecurityDescriptorOwner,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
        FILE_ALL_ACCESS, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo, GetFileInformationByHandle,
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_ALWAYS,
        SetFileInformationByHandle,
    },
    System::{
        SystemServices::{ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

fn check(success: i32) -> io::Result<()> {
    if success == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(crate) fn with_user<T>(f: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    // TokenUser contains the SID in the same pointer-aligned buffer. The
    // callback uses it in place; moving the buffer would invalidate the SID.
    const SIZE: usize = size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize;
    let mut buf = [0usize; SIZE.div_ceil(size_of::<usize>())];
    let mut token = null_mut();
    unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            &mut token,
        ))?;
        let token = OwnedHandle::from_raw_handle(token);
        let user = buf.as_mut_ptr().cast::<TOKEN_USER>();
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.cast(),
            size_of_val(&buf) as u32,
            &mut 0,
        ))?;
        f((*user).User.Sid)
    }
}

fn protected<T>(
    dir: bool,
    create: impl FnOnce(&SECURITY_ATTRIBUTES, PSID) -> io::Result<T>,
) -> io::Result<T> {
    with_user(|sid| {
        // One DWORD-aligned allow ACE; no inherited grants from the parent.
        const SIZE: usize =
            size_of::<ACL>() + size_of::<ACCESS_ALLOWED_ACE>() + SECURITY_MAX_SID_SIZE as usize;
        let mut buf = [0u32; SIZE.div_ceil(4)];
        let acl = buf.as_mut_ptr().cast();
        let mut descriptor = SECURITY_DESCRIPTOR::default();
        let sd = (&raw mut descriptor).cast();
        let inherit = if dir {
            CONTAINER_INHERIT_ACE | OBJECT_INHERIT_ACE
        } else {
            0
        };
        // The SID, ACL and absolute descriptor all outlive the creation call.
        unsafe {
            check(InitializeAcl(acl, size_of_val(&buf) as u32, ACL_REVISION))?;
            check(AddAccessAllowedAceEx(
                acl,
                ACL_REVISION,
                inherit,
                FILE_ALL_ACCESS,
                sid,
            ))?;
            check(InitializeSecurityDescriptor(
                sd,
                SECURITY_DESCRIPTOR_REVISION,
            ))?;
            check(SetSecurityDescriptorOwner(sd, sid, 0))?;
            check(SetSecurityDescriptorDacl(sd, 1, acl, 0))?;
            check(SetSecurityDescriptorControl(
                sd,
                SE_DACL_PROTECTED,
                SE_DACL_PROTECTED,
            ))?;
        }
        create(
            &SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            },
            sid,
        )
    })
}

// Check the actual open object, including on volumes that ignore creation
// security. Reject null, inheritable-from-parent or multi-principal DACLs.
fn check_acl(file: &File, sid: PSID) -> io::Result<()> {
    let (mut owner, mut acl, mut sd) = (null_mut(), null_mut(), null_mut());
    let mut ace = null_mut();
    let mut control = 0;
    // GetSecurityInfo owns all the returned subobjects in one allocation.
    let private = unsafe {
        let status = GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut sd,
        );
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let private = !owner.is_null()
            && EqualSid(owner, sid) != 0
            && GetSecurityDescriptorControl(sd, &mut control, &mut 0) != 0
            && control & SE_DACL_PROTECTED != 0
            && !acl.is_null()
            && (*acl).AceCount == 1
            && GetAce(acl, 0, &mut ace) != 0
            && u32::from((*ace.cast::<ACE_HEADER>()).AceType) == ACCESS_ALLOWED_ACE_TYPE
            && EqualSid(
                (&raw mut (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast(),
                sid,
            ) != 0;
        LocalFree(sd);
        private
    };
    if !private {
        return Err(io::Error::new(
            ErrorKind::PermissionDenied,
            "expected an owner-only Windows ACL",
        ));
    }
    Ok(())
}

pub(crate) fn require_private(file: &File) -> io::Result<()> {
    with_user(|sid| check_acl(file, sid))
}

fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let path = absolute(path)?;
    if path.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(path.as_os_str().encode_wide().chain([0]).collect())
}

pub(super) fn reparse(meta: &Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

pub(super) fn single_link(file: &File) -> io::Result<bool> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { check(GetFileInformationByHandle(file.as_raw_handle(), &mut info))? };
    Ok(info.nNumberOfLinks == 1)
}

pub(super) fn no_follow(opts: &mut OpenOptions) {
    opts.read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ);
}

pub(crate) fn private_dir(dir: &Path) -> io::Result<Vec<File>> {
    let mut parents = Vec::new();
    let mut path = PathBuf::new();
    for part in absolute(dir)?.components() {
        path.push(part);
        match part {
            Component::Prefix(p)
                if matches!(p.kind(), Prefix::DeviceNS(_) | Prefix::Verbatim(_)) =>
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            Component::Normal(name) if !name.as_encoded_bytes().contains(&b':') => {}
            Component::Prefix(_) | Component::RootDir => continue,
            _ => return Err(ErrorKind::InvalidInput.into()),
        }
        let open = || {
            File::options()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .open(&path)
        };
        let handle = match open() {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                let name = wide(&path)?;
                let result = protected(true, |attrs, _| unsafe {
                    check(CreateDirectoryW(name.as_ptr(), attrs))
                });
                // A concurrent first invocation may have created it first.
                if let Err(err) = result
                    && err.kind() != ErrorKind::AlreadyExists
                {
                    return Err(err);
                }
                open()?
            }
            other => other?,
        };
        let meta = handle.metadata()?;
        if !meta.is_dir() || reparse(&meta) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!(
                    "expected a directory without reparse points: {}",
                    path.display()
                ),
            ));
        }
        parents.push(handle);
    }
    Ok(parents)
}

fn create(path: &Path, disposition: u32, flags: u32) -> io::Result<File> {
    let name = wide(path)?;
    let (access, share) = if disposition == OPEN_ALWAYS {
        (
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
        )
    } else {
        (GENERIC_READ | GENERIC_WRITE | DELETE, 0)
    };
    protected(false, |attrs, sid| {
        // Non-inheritable, synchronous handle. File takes ownership on success.
        let raw = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                share,
                attrs,
                disposition,
                flags | FILE_FLAG_OPEN_REPARSE_POINT,
                null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_handle(raw) };
        if let Err(err) = check_acl(&file, sid) {
            // Do not leave an unprotected template on a volume without ACLs.
            // Delete only our own newly-created object, never an existing lock.
            if disposition == CREATE_NEW && flags & FILE_FLAG_DELETE_ON_CLOSE == 0 {
                let info = FILE_DISPOSITION_INFO { DeleteFile: true };
                unsafe {
                    SetFileInformationByHandle(
                        raw,
                        FileDispositionInfo,
                        (&raw const info).cast(),
                        size_of_val(&info) as u32,
                    );
                }
            }
            return Err(err);
        }
        Ok(file)
    })
}

pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    create(path, CREATE_NEW, 0)
}

pub(crate) fn spool(path: &Path) -> io::Result<File> {
    let _parents = private_dir(path.parent().unwrap())?;
    create(path, CREATE_NEW, FILE_FLAG_DELETE_ON_CLOSE)
}

pub(super) fn key_lock(dir: &Path, parents: &[File]) -> io::Result<File> {
    require_private(parents.last().ok_or(ErrorKind::InvalidInput)?)?;
    let file = create(&dir.join(".identity.lock"), OPEN_ALWAYS, 0)?;
    let meta = file.metadata()?;
    if !meta.is_file() || reparse(&meta) || !single_link(&file)? {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "insecure identity lock",
        ));
    }
    Ok(file)
}

pub(super) fn replace(tmp: &Path, path: &Path) -> io::Result<()> {
    let (from, to) = (wide(tmp)?, wide(path)?);
    unsafe {
        check(MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ))
    }
}
