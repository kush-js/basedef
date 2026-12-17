//! Local identities, atomic state updates and private operator files.

use anyhow::{Context as _, Result, ensure};
use iroh::SecretKey;
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::Path,
};

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
pub(crate) use windows::{private_dir, private_file, spool};

#[cfg(unix)]
pub(crate) fn private_dir(dir: &Path) -> io::Result<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)
}

#[cfg(unix)]
pub(crate) fn private_file(path: &Path) -> io::Result<File> {
    File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

#[cfg(unix)]
pub(crate) fn spool(path: &Path) -> io::Result<File> {
    let file = private_file(path)?;
    fs::remove_file(path)?;
    Ok(file)
}

pub(crate) fn inspect(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(unix)]
            let link = meta.is_symlink();
            #[cfg(windows)]
            let link = windows::reparse(&meta);
            ensure!(
                !link,
                "refusing to follow symlink or reparse point {}",
                path.display()
            );
            Ok(Some(meta))
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err).with_context(|| format!("checking {}", path.display())),
    }
}

// Check the handle, not just a path that could be exchanged before open.
pub(crate) fn open_regular(path: &Path, opts: &mut OpenOptions) -> io::Result<(File, Metadata)> {
    #[cfg(unix)]
    opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    windows::no_follow(opts);
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    #[cfg(unix)]
    let single = meta.nlink() == 1;
    #[cfg(windows)]
    let single = !windows::reparse(&meta) && windows::single_link(&file)?;
    if !meta.is_file() || !single {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            format!("{} must be a regular file without links", path.display()),
        ));
    }
    Ok((file, meta))
}

#[cfg(unix)]
fn sync_dir(directory: &File) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        // sync_all requests F_FULLFSYNC on Darwin. Use plain fsync for a
        // directory, tolerating only filesystems without directory sync.
        if unsafe { libc::fsync(directory.as_raw_fd()) } == -1 {
            let err = io::Error::last_os_error();
            if !matches!(
                err.raw_os_error(),
                Some(libc::EINVAL | libc::ENOTSUP | libc::EOPNOTSUPP)
            ) {
                return Err(err);
            }
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    directory.sync_all()
}

pub(crate) fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("missing state directory")?;
    let dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let directory = private_dir(dir)?;
    if let Some(meta) = inspect(path)? {
        ensure!(meta.is_file(), "{} is not a regular file", path.display());
    }
    let tmp = dir.join(format!(".write-{:016x}", rand::random::<u64>()));
    let mut file = private_file(&tmp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            fs::rename(&tmp, path)?;
            sync_dir(&directory)
        }
        #[cfg(windows)]
        windows::replace(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    drop(directory);
    Ok(result?)
}

pub(crate) fn private_key(dir: &Path, filename: &str) -> Result<SecretKey> {
    let directory = private_dir(dir)?;
    #[cfg(unix)]
    {
        let meta = directory.metadata()?;
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o022 == 0,
            "insecure key directory {}",
            dir.display()
        );
    }
    // Keep the Linux directory lock compatible with running agents. On
    // platforms without directory locking, never unlink the lock file.
    #[cfg(target_os = "linux")]
    let lock = directory;
    #[cfg(all(unix, not(target_os = "linux")))]
    let (lock, _) = open_regular(
        &dir.join(".identity.lock"),
        File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600),
    )?;
    #[cfg(windows)]
    let lock = windows::key_lock(dir, &directory)
        .with_context(|| format!("locking key directory {}", dir.display()))?;
    lock.lock()?;

    let path = dir.join(filename);
    let (mut file, meta) = match open_regular(&path, File::options().read(true)) {
        Ok(opened) => opened,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            let key = SecretKey::generate();
            save(&path, &key.to_bytes())?;
            return Ok(key);
        }
        Err(err) => return Err(err.into()),
    };
    ensure!(meta.len() == 32, "invalid control key {}", path.display());
    #[cfg(unix)]
    ensure!(
        meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "{} must be owner-only (chmod 600)",
        path.display()
    );
    #[cfg(windows)]
    windows::require_private(&file).with_context(|| format!("insecure key {}", path.display()))?;
    let mut bytes = [0; 32];
    file.read_exact(&mut bytes)?;
    Ok(SecretKey::from_bytes(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Barrier, thread};

    #[test]
    fn saving_pins_replaces_the_file_without_mutating_the_previous_snapshot() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let path = tmp.path().join("demo.pins.yml");
        let previous = tmp.path().join("previous");
        save(&path, b"old")?;
        fs::hard_link(&path, &previous)?;
        save(&path, b"new")?;
        assert_eq!(fs::read(previous)?, b"old");
        assert_eq!(fs::read(path)?, b"new");
        Ok(())
    }

    #[test]
    fn concurrent_first_use_publishes_one_identity() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join(".basedef");
        let start = Barrier::new(4);
        let read = || {
            start.wait();
            private_key(&dir, "controller.key").map(|key| key.public())
        };
        thread::scope(|s| -> Result<()> {
            let readers = [s.spawn(read), s.spawn(read), s.spawn(read)];
            let first = read()?;
            for reader in readers {
                assert_eq!(reader.join().unwrap()?, first);
            }
            assert_eq!(private_key(&dir, "controller.key")?.public(), first);
            Ok(())
        })
    }

    #[test]
    fn unprotected_keys_are_not_adopted_or_rotated() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join(".basedef");
        let _directory = private_dir(&dir)?;
        let path = dir.join("key");
        // A normal Windows file inherits permissions instead of protecting
        // its DACL against later changes to the parent.
        fs::write(&path, [7; 32])?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640))?;
        }
        assert!(private_key(&dir, "key").is_err());
        assert_eq!(fs::read(path)?, [7; 32]);
        Ok(())
    }

    #[test]
    fn linked_keys_are_rejected_without_replacement() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join(".basedef");
        let key = private_key(&dir, "key")?;
        let path = dir.join("key");
        fs::hard_link(&path, tmp.path().join("copy"))?;
        assert!(private_key(&dir, "key").is_err());
        assert_eq!(fs::read(path)?, key.to_bytes());
        Ok(())
    }
}
