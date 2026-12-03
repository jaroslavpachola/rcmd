//! A tree's mode, owner and attribute flags set as a job.

use super::*;

/// Owner and permissions to write. Each `None` leaves that part as it
/// is, which is what makes one job serve both the chmod and the chown
/// windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attrs {
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub mode: Option<u32>,
}

impl Attrs {
    fn is_empty(&self) -> bool {
        *self == Attrs::default()
    }
}

/// MC's advanced chown: owner and/or permissions over whole trees. It
/// is a job rather than a loop because a deep tree is not something to
/// walk between two frames of the UI - and because half way through a
/// recursive chmod is exactly when you want a Cancel button.
pub fn spawn_attrs(paths: Vec<PathBuf>, attrs: Attrs, recursive: bool) -> JobHandle {
    spawn(move |ctx| {
        let total = if recursive {
            scan(&paths).0
        } else {
            paths.len() as u64
        };
        let _ = ctx.tx.send(JobEvent::Total {
            files: total,
            bytes: 0,
        });
        if attrs.is_empty() {
            return Ok(());
        }
        for path in &paths {
            set_attrs(ctx, path, attrs, recursive)?;
        }
        Ok(())
    })
}

fn set_attrs(ctx: &mut Ctx, path: &Path, attrs: Attrs, recursive: bool) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    ctx.progress(path);
    let Some(meta) = ctx.with_retry(path, || path.symlink_metadata())? else {
        return Ok(());
    };
    // children first: a directory that loses its execute bit cannot be
    // walked afterwards, and the recursion has to get in before that
    if recursive && meta.is_dir() {
        let Some(names) = read_names(ctx, path)? else {
            return Ok(());
        };
        for name in names {
            set_attrs(ctx, &path.join(&name), attrs, recursive)?;
        }
    }
    let writer = crate::vfs::LocalFs;
    if attrs.uid.is_some() || attrs.gid.is_some() {
        let done = ctx.with_retry(path, || {
            use crate::vfs::FsWrite;
            writer.set_owner(path, attrs.uid, attrs.gid)
        })?;
        if done.is_none() {
            return Ok(());
        }
    }
    // chmod follows symlinks, so a link's own mode is not a thing to set
    if let Some(mode) = attrs.mode
        && !meta.is_symlink()
    {
        let done = ctx.with_retry(path, || {
            use crate::vfs::FsWrite;
            writer.set_mode(path, mode)
        })?;
        if done.is_none() {
            return Ok(());
        }
    }
    ctx.files_done += 1;
    ctx.progress(path);
    Ok(())
}
