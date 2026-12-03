//! Live Linux FUSE-3 mount adapter over `kiln-workspace-branchfs`.
//!
//! Bridges kernel `/dev/fuse` operations via pure-Rust `fuser 0.18` directly
//! into [`BranchVfs`], enforcing `cap-root-core` write fencing, symlink
//! confinement, `StorageQuota`, and `O_RDONLY`-only passthrough without a
//! single `unsafe` block or `libfuse3` C library dependency.

#![forbid(unsafe_code)]
#![deny(
    clippy::dbg_macro,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::todo,
    clippy::unimplemented,
    clippy::unwrap_used
)]

pub mod coordinator;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use fuser::{
    BackgroundSession, BackingId, BsdFileFlags, Config, Errno, FileAttr as FuseAttr, FileHandle,
    FileType, Filesystem, FopenFlags, Generation, INodeNo, InitFlags, KernelConfig, LockOwner,
    MountOption, OpenAccMode, OpenFlags, RenameFlags, ReplyAttr, ReplyCreate, ReplyData,
    ReplyDirectory, ReplyEmpty, ReplyEntry, ReplyOpen, ReplyWrite, Request, TimeOrNow, WriteFlags,
};
use kiln_workspace_branchfs::{BranchVfs, FileAttr as VfsAttr, OpenMode, PosixError, VfsEntryKind};

const ENTRY_TTL: Duration = Duration::ZERO;
const DEFAULT_BLKSIZE: u32 = 4096;

#[derive(Debug)]
struct InodeTable {
    next_ino: u64,
    ino_to_path: BTreeMap<u64, String>,
    path_to_ino: BTreeMap<String, u64>,
}

impl InodeTable {
    fn new() -> Self {
        let mut ino_to_path = BTreeMap::new();
        let mut path_to_ino = BTreeMap::new();
        ino_to_path.insert(u64::from(INodeNo::ROOT), ".".to_string());
        path_to_ino.insert(".".to_string(), u64::from(INodeNo::ROOT));
        Self {
            next_ino: 2,
            ino_to_path,
            path_to_ino,
        }
    }

    fn path_for(&self, ino: INodeNo) -> Option<String> {
        self.ino_to_path.get(&u64::from(ino)).cloned()
    }

    fn intern(&mut self, path: &str) -> INodeNo {
        if let Some(existing) = self.path_to_ino.get(path) {
            return INodeNo(*existing);
        }
        let assigned = self.next_ino;
        self.next_ino = self.next_ino.saturating_add(1);
        self.ino_to_path.insert(assigned, path.to_string());
        self.path_to_ino.insert(path.to_string(), assigned);
        INodeNo(assigned)
    }

    fn update_rename(&mut self, src: &str, dst: &str) {
        if let Some(ino) = self.path_to_ino.remove(src) {
            self.ino_to_path.insert(ino, dst.to_string());
            self.path_to_ino.insert(dst.to_string(), ino);
        }
    }
}

#[derive(Debug)]
struct OpenEntry {
    path: String,
    _mode: OpenMode,
    _backing: Option<BackingId>,
}

/// Pure-Rust Linux FUSE-3 filesystem backed by a single branch inside [`BranchVfs`].
#[derive(Debug)]
pub struct BranchFuseFs {
    vfs: BranchVfs,
    branch_id: String,
    inodes: Mutex<InodeTable>,
    handles: Mutex<BTreeMap<u64, OpenEntry>>,
    next_fh: AtomicU64,
    passthrough_enabled: AtomicBool,
}

impl BranchFuseFs {
    /// Construct a FUSE-3 filesystem adapter bound to `branch_id` inside `vfs`.
    #[must_use]
    pub fn new(vfs: BranchVfs, branch_id: String) -> Self {
        Self {
            vfs,
            branch_id,
            inodes: Mutex::new(InodeTable::new()),
            handles: Mutex::new(BTreeMap::new()),
            next_fh: AtomicU64::new(1),
            passthrough_enabled: AtomicBool::new(false),
        }
    }

    fn child_path(&self, parent: INodeNo, name: &OsStr) -> Result<String, Errno> {
        let name_str = name.to_str().ok_or(Errno::EINVAL)?;
        let guard = self.inodes.lock().map_err(|_| Errno::EIO)?;
        let parent_path = guard.path_for(parent).ok_or(Errno::ENOENT)?;
        if parent_path == "." {
            Ok(name_str.to_string())
        } else {
            Ok(format!("{parent_path}/{name_str}"))
        }
    }

    fn path_for(&self, ino: INodeNo) -> Result<String, Errno> {
        let guard = self.inodes.lock().map_err(|_| Errno::EIO)?;
        guard.path_for(ino).ok_or(Errno::ENOENT)
    }

    fn intern(&self, path: &str) -> Result<INodeNo, Errno> {
        let mut guard = self.inodes.lock().map_err(|_| Errno::EIO)?;
        Ok(guard.intern(path))
    }

    fn alloc_fh(&self, entry: OpenEntry) -> Result<FileHandle, Errno> {
        let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.handles.lock().map_err(|_| Errno::EIO)?;
        guard.insert(fh, entry);
        Ok(FileHandle(fh))
    }

    fn fuse_attr(req: &Request, ino: INodeNo, attr: &VfsAttr) -> FuseAttr {
        let kind = match attr.kind {
            VfsEntryKind::File => FileType::RegularFile,
            VfsEntryKind::Directory => FileType::Directory,
            VfsEntryKind::Symlink => FileType::Symlink,
        };
        let nlink = if kind == FileType::Directory { 2 } else { 1 };
        let perm = u16::try_from(attr.mode & 0o7777).unwrap_or(0o644);
        let blocks = attr.size.div_ceil(512);
        FuseAttr {
            ino,
            size: attr.size,
            blocks,
            atime: UNIX_EPOCH,
            mtime: UNIX_EPOCH,
            ctime: UNIX_EPOCH,
            crtime: UNIX_EPOCH,
            kind,
            perm,
            nlink,
            uid: req.uid(),
            gid: req.gid(),
            rdev: 0,
            blksize: DEFAULT_BLKSIZE,
            flags: 0,
        }
    }
}

fn posix_to_errno(error: PosixError) -> Errno {
    Errno::from_i32(error.errno())
}

fn open_mode_from_flags(flags: OpenFlags) -> OpenMode {
    match flags.acc_mode() {
        OpenAccMode::O_RDONLY => OpenMode::ReadOnly,
        OpenAccMode::O_WRONLY | OpenAccMode::O_RDWR => OpenMode::Write,
    }
}

impl Filesystem for BranchFuseFs {
    fn init(&mut self, _req: &Request, config: &mut KernelConfig) -> Result<(), io::Error> {
        // Negotiate FUSE passthrough if supported by the kernel; actual
        // activation in open() remains strictly O_RDONLY on clean base files.
        if config.add_capabilities(InitFlags::FUSE_PASSTHROUGH).is_ok() {
            let _ = config.set_max_stack_depth(1);
            self.passthrough_enabled.store(true, Ordering::Release);
        }
        Ok(())
    }

    fn lookup(&self, req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEntry) {
        let Ok(path) = self.child_path(parent, name) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.lookup(&self.branch_id, &path) {
            Ok(attr) => match self.intern(&path) {
                Ok(ino) => {
                    reply.entry(&ENTRY_TTL, &Self::fuse_attr(req, ino, &attr), Generation(0));
                }
                Err(err) => reply.error(err),
            },
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn getattr(&self, req: &Request, ino: INodeNo, _fh: Option<FileHandle>, reply: ReplyAttr) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.getattr(&self.branch_id, &path) {
            Ok(attr) => reply.attr(&ENTRY_TTL, &Self::fuse_attr(req, ino, &attr)),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn setattr(
        &self,
        req: &Request,
        ino: INodeNo,
        _mode: Option<u32>,
        _uid: Option<u32>,
        _gid: Option<u32>,
        size: Option<u64>,
        _atime: Option<TimeOrNow>,
        _mtime: Option<TimeOrNow>,
        _ctime: Option<SystemTime>,
        _fh: Option<FileHandle>,
        _crtime: Option<SystemTime>,
        _chgtime: Option<SystemTime>,
        _bkuptime: Option<SystemTime>,
        _flags: Option<BsdFileFlags>,
        reply: ReplyAttr,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        if let Some(new_size) = size {
            let current = match self.vfs.read(&self.branch_id, &path) {
                Ok(bytes) => bytes,
                Err(PosixError::NotFound) => Vec::new(),
                Err(err) => {
                    reply.error(posix_to_errno(err));
                    return;
                }
            };
            let target_len = usize::try_from(new_size).unwrap_or(usize::MAX);
            let mut resized = current;
            resized.resize(target_len, 0);
            if let Err(err) = self.vfs.write_full(&self.branch_id, &path, &resized) {
                reply.error(posix_to_errno(err));
                return;
            }
        }
        match self.vfs.getattr(&self.branch_id, &path) {
            Ok(attr) => reply.attr(&ENTRY_TTL, &Self::fuse_attr(req, ino, &attr)),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn readlink(&self, _req: &Request, ino: INodeNo, reply: ReplyData) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.readlink(&self.branch_id, &path) {
            Ok(target) => reply.data(target.as_os_str().as_encoded_bytes()),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn readdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        mut reply: ReplyDirectory,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        let entries = match self.vfs.readdir(&self.branch_id, &path) {
            Ok(list) => list,
            Err(err) => {
                reply.error(posix_to_errno(err));
                return;
            }
        };

        let mut all: Vec<(INodeNo, FileType, String)> = Vec::with_capacity(entries.len() + 2);
        all.push((ino, FileType::Directory, ".".to_string()));
        all.push((INodeNo::ROOT, FileType::Directory, "..".to_string()));
        for entry in entries {
            let child_path = if path == "." {
                entry.name.clone()
            } else {
                format!("{path}/{}", entry.name)
            };
            let Ok(child_ino) = self.intern(&child_path) else {
                reply.error(Errno::EIO);
                return;
            };
            let kind = match entry.kind {
                VfsEntryKind::File => FileType::RegularFile,
                VfsEntryKind::Directory => FileType::Directory,
                VfsEntryKind::Symlink => FileType::Symlink,
            };
            all.push((child_ino, kind, entry.name));
        }

        let start = usize::try_from(offset).unwrap_or(all.len());
        for (idx, (child_ino, kind, name)) in all.into_iter().enumerate().skip(start) {
            let next_offset = u64::try_from(idx + 1).unwrap_or(u64::MAX);
            if reply.add(child_ino, next_offset, kind, &name) {
                break;
            }
        }
        reply.ok();
    }

    fn open(&self, _req: &Request, ino: INodeNo, flags: OpenFlags, reply: ReplyOpen) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        let mode = open_mode_from_flags(flags);
        let open_handle = match self.vfs.open(&self.branch_id, &path, mode) {
            Ok(handle) => handle,
            Err(err) => {
                reply.error(posix_to_errno(err));
                return;
            }
        };

        // Strictly O_RDONLY passthrough on clean base files when negotiated & permitted.
        if mode == OpenMode::ReadOnly
            && self.passthrough_enabled.load(Ordering::Acquire)
            && let Some(ref backing_path) = open_handle.passthrough_backing
            && let Ok(file) = File::open(backing_path)
            && let Ok(backing_id) = reply.open_backing(&file)
        {
            let fh = self.next_fh.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut guard) = self.handles.lock() {
                reply.opened_passthrough(FileHandle(fh), FopenFlags::empty(), &backing_id);
                guard.insert(
                    fh,
                    OpenEntry {
                        path,
                        _mode: mode,
                        _backing: Some(backing_id),
                    },
                );
                return;
            }
        }

        match self.alloc_fh(OpenEntry {
            path,
            _mode: mode,
            _backing: None,
        }) {
            Ok(fh) => reply.opened(fh, FopenFlags::empty()),
            Err(err) => reply.error(err),
        }
    }

    fn create(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        mode: u32,
        _umask: u32,
        _flags: i32,
        reply: ReplyCreate,
    ) {
        let Ok(path) = self.child_path(parent, name) else {
            reply.error(Errno::EINVAL);
            return;
        };
        if let Err(err) = self.vfs.create(&self.branch_id, &path, mode & 0o777) {
            reply.error(posix_to_errno(err));
            return;
        }
        let attr = match self.vfs.getattr(&self.branch_id, &path) {
            Ok(a) => a,
            Err(err) => {
                reply.error(posix_to_errno(err));
                return;
            }
        };
        let Ok(ino) = self.intern(&path) else {
            reply.error(Errno::EIO);
            return;
        };
        match self.alloc_fh(OpenEntry {
            path,
            _mode: OpenMode::Write,
            _backing: None,
        }) {
            Ok(fh) => reply.created(
                &ENTRY_TTL,
                &Self::fuse_attr(req, ino, &attr),
                Generation(0),
                fh,
                FopenFlags::empty(),
            ),
            Err(err) => reply.error(err),
        }
    }

    fn read(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        offset: u64,
        size: u32,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyData,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.read(&self.branch_id, &path) {
            Ok(bytes) => {
                let start = usize::try_from(offset).unwrap_or(bytes.len());
                if start >= bytes.len() {
                    reply.data(&[]);
                    return;
                }
                let end = start.saturating_add(size as usize).min(bytes.len());
                reply.data(bytes.get(start..end).unwrap_or(&[]));
            }
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn write(
        &self,
        _req: &Request,
        ino: INodeNo,
        fh: FileHandle,
        offset: u64,
        data: &[u8],
        _write_flags: WriteFlags,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        reply: ReplyWrite,
    ) {
        let path = {
            let guard = self.handles.lock().ok();
            guard
                .as_ref()
                .and_then(|map| map.get(&u64::from(fh)).map(|e| e.path.clone()))
                .or_else(|| self.path_for(ino).ok())
        };
        let Some(path) = path else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.write(&self.branch_id, &path, offset, data) {
            Ok(written) => reply.written(u32::try_from(written).unwrap_or(u32::MAX)),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn mkdir(
        &self,
        req: &Request,
        parent: INodeNo,
        name: &OsStr,
        _mode: u32,
        _umask: u32,
        reply: ReplyEntry,
    ) {
        let Ok(path) = self.child_path(parent, name) else {
            reply.error(Errno::EINVAL);
            return;
        };
        if let Err(err) = self.vfs.mkdir(&self.branch_id, &path) {
            reply.error(posix_to_errno(err));
            return;
        }
        match (self.intern(&path), self.vfs.getattr(&self.branch_id, &path)) {
            (Ok(ino), Ok(attr)) => {
                reply.entry(&ENTRY_TTL, &Self::fuse_attr(req, ino, &attr), Generation(0));
            }
            (_, Err(err)) => reply.error(posix_to_errno(err)),
            (Err(err), _) => reply.error(err),
        }
    }

    fn unlink(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Ok(path) = self.child_path(parent, name) else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.vfs.unlink(&self.branch_id, &path) {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn rmdir(&self, _req: &Request, parent: INodeNo, name: &OsStr, reply: ReplyEmpty) {
        let Ok(path) = self.child_path(parent, name) else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.vfs.rmdir(&self.branch_id, &path) {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn symlink(
        &self,
        req: &Request,
        parent: INodeNo,
        link_name: &OsStr,
        target: &Path,
        reply: ReplyEntry,
    ) {
        let Ok(link_path) = self.child_path(parent, link_name) else {
            reply.error(Errno::EINVAL);
            return;
        };
        let Some(target_str) = target.to_str() else {
            reply.error(Errno::EINVAL);
            return;
        };
        if let Err(err) = self.vfs.symlink(&self.branch_id, &link_path, target_str) {
            reply.error(posix_to_errno(err));
            return;
        }
        match (
            self.intern(&link_path),
            self.vfs.getattr(&self.branch_id, &link_path),
        ) {
            (Ok(ino), Ok(attr)) => {
                reply.entry(&ENTRY_TTL, &Self::fuse_attr(req, ino, &attr), Generation(0));
            }
            (_, Err(err)) => reply.error(posix_to_errno(err)),
            (Err(err), _) => reply.error(err),
        }
    }

    fn rename(
        &self,
        _req: &Request,
        parent: INodeNo,
        name: &OsStr,
        newparent: INodeNo,
        newname: &OsStr,
        _flags: RenameFlags,
        reply: ReplyEmpty,
    ) {
        let (Ok(src), Ok(dst)) = (
            self.child_path(parent, name),
            self.child_path(newparent, newname),
        ) else {
            reply.error(Errno::EINVAL);
            return;
        };
        match self.vfs.rename(&self.branch_id, &src, &dst) {
            Ok(()) => {
                if let Ok(mut guard) = self.inodes.lock() {
                    guard.update_rename(&src, &dst);
                }
                reply.ok();
            }
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn link(
        &self,
        req: &Request,
        ino: INodeNo,
        newparent: INodeNo,
        newname: &OsStr,
        reply: ReplyEntry,
    ) {
        let (Ok(src), Ok(dst)) = (self.path_for(ino), self.child_path(newparent, newname)) else {
            reply.error(Errno::EINVAL);
            return;
        };
        if let Err(err) = self.vfs.link(&self.branch_id, &src, &dst) {
            reply.error(posix_to_errno(err));
            return;
        }
        match (self.intern(&dst), self.vfs.getattr(&self.branch_id, &dst)) {
            (Ok(new_ino), Ok(attr)) => {
                reply.entry(
                    &ENTRY_TTL,
                    &Self::fuse_attr(req, new_ino, &attr),
                    Generation(0),
                );
            }
            (_, Err(err)) => reply.error(posix_to_errno(err)),
            (Err(err), _) => reply.error(err),
        }
    }

    fn flush(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        _lock_owner: LockOwner,
        reply: ReplyEmpty,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.flush(&self.branch_id, &path) {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn fsync(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        datasync: bool,
        reply: ReplyEmpty,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.fsync(&self.branch_id, &path, datasync) {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn fsyncdir(
        &self,
        _req: &Request,
        ino: INodeNo,
        _fh: FileHandle,
        _datasync: bool,
        reply: ReplyEmpty,
    ) {
        let Ok(path) = self.path_for(ino) else {
            reply.error(Errno::ENOENT);
            return;
        };
        match self.vfs.fsyncdir(&self.branch_id, &path) {
            Ok(()) => reply.ok(),
            Err(err) => reply.error(posix_to_errno(err)),
        }
    }

    fn release(
        &self,
        _req: &Request,
        _ino: INodeNo,
        fh: FileHandle,
        _flags: OpenFlags,
        _lock_owner: Option<LockOwner>,
        _flush: bool,
        reply: ReplyEmpty,
    ) {
        if let Ok(mut guard) = self.handles.lock() {
            let _ = guard.remove(&u64::from(fh));
        }
        reply.ok();
    }
}

/// Spawn a live Linux FUSE-3 mount for `branch_id` at `mountpoint`.
/// Dropping the returned [`BackgroundSession`] unmounts cleanly.
///
/// # Errors
/// Returns an I/O error if `/dev/fuse` or `fusermount3` mount initialization fails.
pub fn spawn_branch_mount(
    vfs: BranchVfs,
    branch_id: String,
    mountpoint: &Path,
) -> io::Result<BackgroundSession> {
    std::fs::create_dir_all(mountpoint)?;
    let mut cfg = Config::default();
    cfg.mount_options.extend([
        MountOption::FSName(format!("kiln-branchfs-{branch_id}")),
        MountOption::Subtype("kiln-branchfs".to_string()),
        MountOption::NoDev,
        MountOption::NoSuid,
    ]);
    let fs = BranchFuseFs::new(vfs, branch_id);
    fuser::spawn_mount(fs, mountpoint, &cfg)
}
