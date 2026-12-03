//! Deleting: to the trash or for good, a remote panel's files, a
//! restore from the trash, and a wipe that overwrites first.

use super::*;

pub fn spawn_delete(paths: Vec<PathBuf>, permanent: bool) -> JobHandle {
    spawn(move |ctx| {
        if permanent {
            let (files, _) = scan(&paths);
            let _ = ctx.tx.send(JobEvent::Total { files, bytes: 0 });
            for path in &paths {
                delete_tree(ctx, path)?;
            }
        } else {
            let _ = ctx.tx.send(JobEvent::Total {
                files: paths.len() as u64,
                bytes: 0,
            });
            for path in &paths {
                if ctx.cancelled() {
                    return Err(Aborted);
                }
                ctx.progress(path);
                if ctx.with_retry(path, || trash::delete(path))?.is_some() {
                    ctx.files_done += 1;
                    let _ = ctx.tx.send(JobEvent::Trashed { path: path.clone() });
                    ctx.progress(path);
                }
            }
        }
        Ok(())
    })
}

/// Take things out of the trash, back where they came from. `by_origin`
/// names them by where they were - an undo of F8, which knows nothing
/// else - and otherwise they are paths in a `trash://` panel, which is
/// F6 there. Something in the way at home is an error to Retry or Skip,
/// never an overwrite.
pub fn spawn_restore(
    trash: Arc<crate::trashcan::TrashFs>,
    paths: Vec<PathBuf>,
    by_origin: bool,
) -> JobHandle {
    spawn(move |ctx| {
        let _ = ctx.tx.send(JobEvent::Total {
            files: paths.len() as u64,
            bytes: 0,
        });
        for path in &paths {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            ctx.progress(path);
            let restore = || match by_origin {
                true => {
                    let item = trash.find(path).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::NotFound, "no longer in the trash")
                    })?;
                    crate::trashcan::restore(&item).map(|()| item.original)
                }
                false => trash.restore(path),
            };
            if let Some(back) = ctx.with_retry(path, restore)? {
                ctx.files_done += 1;
                let _ = ctx.tx.send(JobEvent::Restored { path: back });
                ctx.progress(path);
            }
        }
        Ok(())
    })
}

/// Overwrite every byte of each file, then unlink it. Far calls this
/// wipe and keeps it on Alt+Del.
///
/// What it promises is what it does: the bytes that were in those
/// blocks are written over once, and `fsync` is asked to put that on
/// the device. What it cannot promise is that no copy survives - a
/// copy-on-write filesystem writes the zeroes somewhere else, an SSD's
/// controller may do the same, and a snapshot or a backup was never
/// this file's to overwrite. It is a better delete, not an erasure.
pub fn spawn_wipe(paths: Vec<PathBuf>) -> JobHandle {
    spawn(move |ctx| {
        let (files, bytes) = scan(&paths);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        for path in &paths {
            wipe_tree(ctx, path)?;
        }
        Ok(())
    })
}

fn wipe_tree(ctx: &mut Ctx, path: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) => return ctx.error(path, &err.to_string()),
    };
    // a symlink has no bytes of its own worth overwriting; the file it
    // points at is not the one that was asked for
    if meta.is_dir() {
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(err) => return ctx.error(path, &err.to_string()),
        };
        for entry in entries.flatten() {
            wipe_tree(ctx, &entry.path())?;
        }
        return match fs::remove_dir(path) {
            Ok(()) => {
                ctx.files_done += 1;
                ctx.progress(path);
                Ok(())
            }
            Err(err) => ctx.error(path, &err.to_string()),
        };
    }
    if meta.is_file()
        && let Err(err) = overwrite(path, meta.len())
    {
        return ctx.error(path, &err.to_string());
    }
    match fs::remove_file(path) {
        Ok(()) => {
            ctx.files_done += 1;
            ctx.bytes_done += meta.len();
            ctx.progress(path);
            Ok(())
        }
        Err(err) => ctx.error(path, &err.to_string()),
    }
}

/// One pass of zeroes over the whole file, flushed to the device.
fn overwrite(path: &Path, len: u64) -> io::Result<()> {
    let mut file = fs::OpenOptions::new().write(true).open(path)?;
    let zeros = vec![0u8; 64 * 1024];
    let mut left = len;
    while left > 0 {
        let take = left.min(zeros.len() as u64) as usize;
        file.write_all(&zeros[..take])?;
        left -= take as u64;
    }
    file.sync_all()
}

/// Delete through a provider's write half (always permanent - there is
/// no remote trash).
pub fn spawn_delete_fs(fs: Arc<dyn FsProvider>, paths: Vec<PathBuf>) -> JobHandle {
    spawn(move |ctx| {
        if fs.writer().is_none() {
            let first = paths.first().cloned().unwrap_or_default();
            return ctx.error(&first, "filesystem is read-only");
        }
        let (files, _) = scan_provider(&*fs, &paths);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes: 0 });
        for path in &paths {
            delete_tree_fs(ctx, &*fs, path)?;
        }
        Ok(())
    })
}

pub(super) fn delete_tree_fs(
    ctx: &mut Ctx,
    fs: &dyn FsProvider,
    path: &Path,
) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(entry) = ctx.with_retry(path, || fs.stat(path))? else {
        return Ok(());
    };
    let writer = fs.writer().expect("checked in spawn_delete_fs");
    if entry.kind == EntryKind::Dir {
        let Some(children) = ctx.with_retry(path, || fs.read_dir(path))? else {
            return Ok(());
        };
        for child in children {
            delete_tree_fs(ctx, fs, &path.join(&child.name))?;
        }
        ctx.with_retry(path, || writer.remove_dir(path))?;
    } else {
        ctx.progress(path);
        if ctx.with_retry(path, || writer.remove_file(path))?.is_some() {
            ctx.files_done += 1;
        }
    }
    Ok(())
}

fn delete_tree(ctx: &mut Ctx, path: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(meta) = ctx.with_retry(path, || path.symlink_metadata())? else {
        return Ok(());
    };
    if meta.is_dir() {
        let Some(names) = read_names(ctx, path)? else {
            return Ok(());
        };
        for name in names {
            delete_tree(ctx, &path.join(&name))?;
        }
        ctx.with_retry(path, || fs::remove_dir(path))?;
    } else {
        ctx.progress(path);
        if ctx.with_retry(path, || fs::remove_file(path))?.is_some() {
            ctx.files_done += 1;
        }
    }
    Ok(())
}
