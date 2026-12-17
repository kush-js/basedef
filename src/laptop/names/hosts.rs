//! Never replace the hosts inode: it may be a mount point and carries the
//! machine's ACLs, owner and security labels. Append on join, and on leave
//! move only the bytes following the verified, owned block.

use super::{Plan, valid_id};
use crate::state;
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    collections::HashSet,
    fmt::Write as _,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    net::IpAddr,
    ops::Range,
    path::Path,
};

const MARK: &str = "# basedef-wire ";
const DAMAGED: &str = "damaged basedef Wire block in the system hosts file; refusing to edit";
const CHANGED: &str = "system hosts file changed during Wire update";

// Only the ASCII tokens matter. Never decode and re-encode user content,
// including comments in legacy code pages or a UTF-16 Windows hosts file.
struct Text<'a> {
    bom: &'a [u8],
    bytes: Cow<'a, [u8]>,
}

impl<'a> Text<'a> {
    fn read(raw: &'a [u8]) -> Result<Self> {
        let (bom, bytes) = match raw {
            [0xff, 0xfe, rest @ ..] | [0xfe, 0xff, rest @ ..] => {
                ensure!(rest.len().is_multiple_of(2), "truncated UTF-16 hosts file");
                let read = if raw[0] == 0xff {
                    u16::from_le_bytes
                } else {
                    u16::from_be_bytes
                };
                let bytes = rest
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| read(b).min(255) as u8);
                (&raw[..2], Cow::Owned(bytes.collect()))
            }
            [0xef, 0xbb, 0xbf, rest @ ..] => (&raw[..3], Cow::Borrowed(rest)),
            _ => (&raw[..0], Cow::Borrowed(raw)),
        };
        ensure!(!bytes.contains(&0), "unexpected NUL in system hosts file");
        Ok(Self { bom, bytes })
    }

    fn offset(&self, n: usize) -> usize {
        self.bom.len() + if self.bom.len() == 2 { n * 2 } else { n }
    }

    // Check every boundary and checksum before deleting anything. An added
    // user line, missing end marker or duplicated block is not ours to repair.
    fn block(&self, target: &str) -> Result<Option<Range<usize>>> {
        let mut ids = HashSet::new();
        let mut open = None;
        let mut found = None;
        let mut at = 0;
        for raw in self.bytes.split_inclusive(|&b| b == b'\n') {
            let pos = at;
            at += raw.len();
            if !raw.trim_ascii_start().starts_with(MARK.as_bytes()) {
                continue;
            }
            let line = raw
                .strip_suffix(b"\r\n")
                .or_else(|| raw.strip_suffix(b"\n"))
                .unwrap_or(raw);
            let tag = std::str::from_utf8(line)?
                .strip_prefix(MARK)
                .context(DAMAGED)?;
            if let Some(hash) = tag.strip_prefix("end ") {
                let (id, start, joined) = open.take().context(DAMAGED)?;
                ensure!(
                    hash == hex::encode(Sha256::digest(&self.bytes[start..pos])),
                    DAMAGED
                );
                ensure!(joined || line.len() != raw.len(), DAMAGED);
                if id == target {
                    let end = if joined { pos + line.len() } else { at };
                    found = Some(self.offset(start)..self.offset(end));
                }
            } else {
                let (kind, id) = tag.split_once(' ').context(DAMAGED)?;
                ensure!(open.is_none() && valid_id(id) && ids.insert(id), DAMAGED);
                let newline = &raw[line.len()..];
                ensure!(
                    !newline.is_empty() && matches!(kind, "begin" | "join"),
                    DAMAGED
                );
                let joined = kind == "join";
                let start = if joined {
                    ensure!(self.bytes[..pos].ends_with(newline), DAMAGED);
                    pos - newline.len()
                } else {
                    pos
                };
                open = Some((id, start, joined));
            }
        }
        ensure!(open.is_none(), DAMAGED);
        Ok(found)
    }

    fn check_conflicts(&self, plan: &Plan<'_>) -> Result<()> {
        for line in self.bytes.split(|&b| b == b'\n' || b == b'\r') {
            let content = line.split(|&b| b == b'#').next().unwrap();
            let mut fields = content
                .split(u8::is_ascii_whitespace)
                .filter(|s| !s.is_empty());
            let Some(first) = fields.next() else { continue };
            if let Ok(addr) = std::str::from_utf8(first).unwrap_or("").parse::<IpAddr>()
                && let IpAddr::V4(ip) = addr.to_canonical()
            {
                ensure!(
                    !plan.used.contains(&ip),
                    "{ip} is already in the system hosts file"
                );
            }
            for field in fields {
                let Ok(name) = std::str::from_utf8(field) else {
                    continue;
                };
                let name = name.trim_end_matches('.');
                if name
                    .as_bytes()
                    .last_chunk::<5>()
                    .is_some_and(|s| s.eq_ignore_ascii_case(b".wire"))
                {
                    ensure!(
                        !plan.names.contains(name)
                            && (!name.as_bytes().iter().any(u8::is_ascii_uppercase)
                                || !plan.names.contains(name.to_ascii_lowercase().as_str())),
                        "{name} is already in the system hosts file"
                    );
                }
            }
        }
        Ok(())
    }

    fn addition(&self, id: &str, plan: &Plan<'_>) -> Result<Vec<u8>> {
        ensure!(
            self.block(id)?.is_none(),
            "Wire already has system hosts entries"
        );
        self.check_conflicts(plan)?;
        let crlf = self
            .bytes
            .iter()
            .position(|&b| b == b'\n')
            .map_or(cfg!(windows), |i| self.bytes[..i].ends_with(b"\r"));
        let nl = if crlf { "\r\n" } else { "\n" };
        // When the original lacks a final newline, own the *leading*
        // separator, not a trailing one. Sessions can then leave in any order.
        let joined = !self.bytes.is_empty() && !self.bytes.ends_with(b"\n");
        let mut block = if joined {
            format!("{nl}{MARK}join {id}{nl}")
        } else {
            format!("{MARK}begin {id}{nl}")
        };
        for (route, ip) in plan.entries() {
            write!(block, "{ip}\t{}{nl}", route.name)?;
        }
        let hash = hex::encode(Sha256::digest(block.as_bytes()));
        write!(block, "{MARK}end {hash}")?;
        if !joined {
            block.push_str(nl);
        }
        Ok(match self.bom {
            [0xff, 0xfe] => block.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            [0xfe, 0xff] => block.encode_utf16().flat_map(u16::to_be_bytes).collect(),
            _ => block.into_bytes(),
        })
    }
}

struct Hosts<'a> {
    path: &'a Path,
    file: File,
    original: Vec<u8>,
}

impl<'a> Hosts<'a> {
    fn open(path: &'a Path, append: bool) -> Result<Option<Self>> {
        let mut options = File::options();
        options.read(true).write(true);
        if append && cfg!(unix) {
            options.append(true);
        }
        let (mut file, _meta) = match state::open_regular(path, &mut options) {
            Ok(pair) => pair,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("opening {}", path.display())),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                _meta.uid() == unsafe { libc::geteuid() } && _meta.mode() & 0o6022 == 0,
                "insecure ownership or permissions on {}",
                path.display()
            );
            // A previous writer's lock can outlive close briefly on macOS.
            // Wait for the inode before reading, but don't stall leave on a
            // long-lived external editor.
            use std::time::{Duration, Instant};
            let start = Instant::now();
            loop {
                match file.try_lock() {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock)
                        if start.elapsed() < Duration::from_secs(2) =>
                    {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(err) => return Err(err).context("locking system hosts file"),
                }
            }
        }
        // On Windows open_regular denies sharing for writes and deletes.
        let mut original = Vec::new();
        file.read_to_end(&mut original)?;
        Ok(Some(Self {
            path,
            file,
            original,
        }))
    }

    #[cfg(unix)]
    fn check_snapshot(&mut self) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let path = std::fs::symlink_metadata(self.path)?;
        let fd = self.file.metadata()?;
        ensure!(
            path.dev() == fd.dev()
                && path.ino() == fd.ino()
                && fd.nlink() == 1
                && fd.len() == self.original.len() as u64,
            CHANGED
        );
        // Non-cooperating editors may have written in place while listeners
        // (and on Darwin, aliases) were being created.
        self.file.rewind()?;
        let mut buf = [0; 8192];
        for chunk in self.original.chunks(buf.len()) {
            self.file.read_exact(&mut buf[..chunk.len()])?;
            ensure!(&buf[..chunk.len()] == chunk, CHANGED);
        }
        Ok(())
    }

    fn update(mut self, cut: Range<usize>, append: &[u8]) -> Result<()> {
        #[cfg(unix)]
        self.check_snapshot()?;
        let file = &mut self.file;
        let size = self.original.len() as u64;
        let pos = SeekFrom::Start(cut.start as u64);
        file.seek(pos)?;
        let write = (|| -> Result<()> {
            if cut.is_empty() {
                file.write_all(append)?;
            } else {
                file.write_all(&self.original[cut.end..])?;
                ensure!(file.metadata()?.len() == size, CHANGED);
                file.set_len(size - cut.len() as u64)?;
            }
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write {
            // Never truncate up front. Recover the old tail on a short write,
            // disk-full or sync error without replacing the file or its ACLs.
            let rollback = (|| -> Result<()> {
                file.seek(pos)?;
                if cut.is_empty() {
                    let written = file.metadata()?.len().checked_sub(size).context(CHANGED)?;
                    ensure!(written <= append.len() as u64, CHANGED);
                    let mut part = vec![0; written as usize];
                    file.read_exact(&mut part)?;
                    ensure!(append.starts_with(&part), CHANGED);
                    file.set_len(size)?;
                } else {
                    file.write_all(&self.original[cut.start..])?;
                }
                file.sync_all()?;
                Ok(())
            })();
            rollback.with_context(|| format!("restoring {} after {err}", self.path.display()))?;
            return Err(err).with_context(|| format!("updating {}", self.path.display()));
        }
        Ok(())
    }
}

pub(super) struct Pending<'a> {
    hosts: Hosts<'a>,
    addition: Vec<u8>,
}

impl<'a> Pending<'a> {
    pub(super) fn prepare(path: &'a Path, id: &str, plan: &Plan<'_>) -> Result<Self> {
        let hosts = Hosts::open(path, true)?.context("missing system hosts file")?;
        let addition = Text::read(&hosts.original)?.addition(id, plan)?;
        Ok(Self { hosts, addition })
    }

    pub(super) fn publish(self) -> Result<()> {
        let end = self.hosts.original.len();
        self.hosts.update(end..end, &self.addition)
    }
}

pub(super) fn remove(path: &Path, id: &str) -> Result<bool> {
    let Some(hosts) = Hosts::open(path, false)? else {
        return Ok(false);
    };
    let Some(range) = Text::read(&hosts.original)?.block(id)? else {
        return Ok(false);
    };
    hosts.update(range, &[])?;
    Ok(true)
}
