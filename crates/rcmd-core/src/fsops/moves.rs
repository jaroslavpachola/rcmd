//! Moving: a rename where it can be, a copy and a delete where it
//! cannot, and the undo of a move.

use super::*;

pub fn spawn_move(
    sources: Vec<PathBuf>,
    dest: PathBuf,
    opts: TransferOpts,
    rename: Option<Rename>,
) -> JobHandle {
    spawn_with(opts, move |ctx| {
        let sources = filter_sources(sources, rename.as_ref());
        // Totals start as item counts; a cross-device fallback re-announces
        // them with real file/byte numbers for that subtree.
        let mut totals = (sources.len() as u64, 0u64);
        let _ = ctx.tx.send(JobEvent::Total {
            files: totals.0,
            bytes: totals.1,
        });
        let multiple = sources.len() > 1;
        let into_dir = dest.is_dir() || multiple;
        for src in &sources {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            let target = renamed_target(src, &dest, multiple, into_dir, ctx.opts, rename.as_ref());
            move_one(ctx, src, &target, &mut totals)?;
        }
        Ok(())
    })
}

/// Put moved items back: every pair is `(from, to)` as it was reported
/// by [`JobEvent::Moved`], walked newest first so a move that displaced
/// another is undone in the order it happened. A pair whose item is no
/// longer at `to`, or whose `from` is occupied again, is left alone and
/// counted as skipped - an undo that overwrote something would be a
/// second accident rather than the end of the first.
pub fn spawn_undo_move(pairs: Vec<(PathBuf, PathBuf)>) -> JobHandle {
    spawn(move |ctx| {
        let _ = ctx.tx.send(JobEvent::Total {
            files: pairs.len() as u64,
            bytes: 0,
        });
        let mut totals = (pairs.len() as u64, 0u64);
        for (from, to) in pairs.iter().rev() {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            if !to.exists() {
                ctx.skipped += 1;
                continue;
            }
            if from.exists() {
                ctx.skipped += 1;
                continue;
            }
            if let Some(parent) = from.parent()
                && !parent.exists()
                && fs::create_dir_all(parent).is_err()
            {
                ctx.skipped += 1;
                continue;
            }
            move_one(ctx, to, from, &mut totals)?;
        }
        Ok(())
    })
}

fn move_one(ctx: &mut Ctx, src: &Path, dst: &Path, totals: &mut (u64, u64)) -> Result<(), Aborted> {
    ctx.progress(src);
    ctx.copy_root = Some(src.to_path_buf());
    let same = fs::symlink_metadata(src).is_ok_and(|meta| same_file(&meta, dst, false));
    if src == dst || same {
        return ctx.error(src, "source and destination are the same file");
    }
    if inside(ctx, dst, src) {
        return ctx.error(src, "cannot move a directory into itself");
    }
    if ctx.may_overwrite(FileFacts::of_path(src), dst, false)? == Overwrite::Skip {
        return Ok(());
    }
    // whether this move can be taken back afterwards: only if nothing
    // was standing where it landed
    let clean = !dst.exists();
    loop {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        match fs::rename(src, dst) {
            Ok(()) => {
                ctx.files_done += 1;
                ctx.moved(clean, src, dst);
                ctx.progress(src);
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::CrossesDevices => {
                // becomes a real copy: swap this item's "1" for its file
                // count and add its bytes so the gauge means something
                let (files, bytes) = scan(std::slice::from_ref(&src.to_path_buf()));
                totals.0 = totals.0.saturating_sub(1) + files;
                totals.1 += bytes;
                let _ = ctx.tx.send(JobEvent::Total {
                    files: totals.0,
                    bytes: totals.1,
                });
                let before = ctx.skipped;
                move_across(ctx, src, dst)?;
                // a half-moved tree has no single rename that undoes it
                ctx.moved(clean && ctx.skipped == before, src, dst);
                ctx.progress(src);
                return Ok(());
            }
            Err(err) => match ctx.ask_error(src, err.to_string())? {
                Decision::Retry => continue,
                Decision::Skip => return Ok(()),
            },
        }
    }
}

/// The move `rename` could not do: copy, then delete the source - but
/// only what arrived. A file whose copy was skipped, by an overwrite
/// answer or an error answer, stays where it was, and so does every
/// directory above it; the old copy-everything-then-delete-everything
/// deleted what it had skipped.
pub(super) fn move_across(ctx: &mut Ctx, src: &Path, dst: &Path) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(meta) = ctx.with_retry(src, || src.symlink_metadata())? else {
        return Ok(());
    };
    let before = ctx.skipped;
    if !meta.is_dir() {
        copy_tree(ctx, src, dst)?;
        if ctx.skipped == before {
            ctx.with_retry(src, || fs::remove_file(src))?;
        }
        return Ok(());
    }
    if inside(ctx, dst, src) {
        return ctx.error(src, "cannot move a directory into itself");
    }
    let created = ctx.with_retry(dst, || match fs::create_dir(dst) {
        Err(ref e) if e.kind() == io::ErrorKind::AlreadyExists && dst.is_dir() => Ok(()),
        other => other,
    })?;
    if created.is_none() {
        return Ok(());
    }
    let Some(names) = read_names(ctx, src)? else {
        return Ok(());
    };
    for name in names {
        move_across(ctx, &src.join(&name), &dst.join(&name))?;
    }
    if ctx.opts.preserve
        && let Ok(dir) = fs::File::open(dst)
    {
        preserve_attrs(&dir, src, &meta);
    }
    if ctx.skipped == before {
        ctx.with_retry(src, || fs::remove_dir(src))?;
    }
    Ok(())
}
