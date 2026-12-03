//! Archives made and changed: zip and tar packing, and members added to
//! or taken out of an archive in place.

use super::*;

/// Copy local files INTO a zip archive. The archive is rewritten to a
/// temp file that renames over it: surviving members are copied across
/// still compressed, so nothing is decoded and re-encoded, and a member
/// with the same name as one being written is **replaced** rather than
/// shadowed by a second copy of the name. Appending in place was
/// cheaper and left two members with one name, which every reader
/// resolves its own way.
pub fn spawn_pack_zip(
    sources: Vec<PathBuf>,
    archive: PathBuf,
    inside: PathBuf,
    level: Option<u32>,
) -> JobHandle {
    spawn(move |ctx| {
        let (files, bytes) = scan(&sources);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        // what is about to be written; a member already there under one
        // of these names is replaced rather than shadowed
        let replacing: Vec<PathBuf> = sources
            .iter()
            .map(|src| inside.join(src.file_name().unwrap_or_default()))
            .collect();
        let temp = {
            let dir = archive.parent().unwrap_or_else(|| Path::new("."));
            let name = archive.file_name().unwrap_or_default().to_string_lossy();
            dir.join(format!(".{name}.rcmd-{}", std::process::id()))
        };
        let mut zip = match fs::File::create(&temp) {
            Ok(file) => zip::ZipWriter::new(file),
            Err(err) => {
                ctx.error(&archive, &err.to_string())?;
                return Ok(());
            }
        };
        // stream the members that survive across, uncompressed-copied
        // so nothing is decoded and re-encoded on the way
        let carried = (|| -> io::Result<()> {
            if !archive.exists() {
                // nothing to carry across: a name that is not there yet
                // is how packing creates an archive instead of adding
                // to one
                return Ok(());
            }
            let file = fs::File::open(&archive)?;
            let mut old = zip::ZipArchive::new(file)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            for i in 0..old.len() {
                let member = old
                    .by_index_raw(i)
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                let Some(rel) = member.enclosed_name() else {
                    continue;
                };
                if replacing.iter().any(|target| under(&rel, target)) {
                    continue;
                }
                zip.raw_copy_file(member)
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            }
            Ok(())
        })();
        if let Err(err) = carried {
            let _ = zip.finish();
            let _ = fs::remove_file(&temp);
            ctx.error(&archive, &err.to_string())?;
            return Ok(());
        }

        let mut outcome = Ok(());
        for src in &sources {
            if ctx.cancelled() {
                outcome = Err(Aborted);
                break;
            }
            let name = src.file_name().unwrap_or_default();
            if let Err(abort) = pack_tree(ctx, &mut zip, src, &inside.join(name), level) {
                outcome = Err(abort);
                break;
            }
        }
        // always finalize: without the central directory the zip is broken
        if let Err(err) = zip.finish() {
            let _ = ctx.error(&archive, &format!("finalizing archive: {err}"));
        }
        match outcome {
            Ok(()) => {
                if let Err(err) = fs::rename(&temp, &archive) {
                    let _ = fs::remove_file(&temp);
                    return ctx.error(&archive, &format!("replacing archive: {err}"));
                }
                Ok(())
            }
            Err(abort) => {
                // the original is untouched: only the temp is discarded
                let _ = fs::remove_file(&temp);
                Err(abort)
            }
        }
    })
}

/// One change to make inside an archive. A path is relative to the
/// archive's root, the way a panel inside one addresses things.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArchiveOp {
    /// Drop this member, and everything under it if it is a directory.
    Remove(PathBuf),
    /// Move a member, and everything under it, to a new path.
    Rename { from: PathBuf, to: PathBuf },
    /// Add a directory entry that holds nothing yet.
    Mkdir(PathBuf),
}

impl ArchiveOp {
    /// What this op does to one existing member's path: `None` drops
    /// it, `Some(path)` keeps it there.
    pub(super) fn apply(ops: &[ArchiveOp], path: &Path) -> Option<PathBuf> {
        let mut path = path.to_path_buf();
        for op in ops {
            match op {
                ArchiveOp::Remove(target) => {
                    if under(&path, target) {
                        return None;
                    }
                }
                ArchiveOp::Rename { from, to } => {
                    if let Ok(rest) = path.strip_prefix(from) {
                        // joining an empty rest would append a separator,
                        // and a trailing slash is how an archive says
                        // "directory" - renaming a file must not do that
                        path = if rest.as_os_str().is_empty() {
                            to.clone()
                        } else {
                            to.join(rest)
                        };
                    }
                }
                ArchiveOp::Mkdir(_) => {}
            }
        }
        Some(path)
    }
}

/// A member is "under" a target if it is the target or lives inside it.
fn under(path: &Path, target: &Path) -> bool {
    path == target || path.starts_with(target)
}

/// Edit an archive in one pass: every op is applied while the members
/// stream from the old container into a new one, which then renames
/// over the original.
///
/// One job per *batch*, not per file, which is the whole point - an
/// archive has no way to remove one member in place, so deleting five
/// of them one at a time would rewrite the container five times.
pub fn spawn_archive_edit(archive: PathBuf, ops: Vec<ArchiveOp>) -> JobHandle {
    spawn(move |ctx| {
        let _ = ctx.tx.send(JobEvent::Total {
            files: ops.len() as u64,
            bytes: 0,
        });
        let name = archive
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        let temp = {
            let dir = archive.parent().unwrap_or_else(|| Path::new("."));
            dir.join(format!(".{name}.rcmd-{}", std::process::id()))
        };
        let result = if name.ends_with(".zip") {
            edit_zip(ctx, &archive, &ops, &temp)
        } else if is_tar_name(&name) {
            edit_tar(ctx, &archive, &ops, &name, &temp)
        } else {
            Ok(Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "only .zip and .tar[.gz/xz/bz2] archives can be changed",
            )))
        };
        match result {
            Ok(Ok(())) => {
                if let Err(err) = fs::rename(&temp, &archive) {
                    let _ = fs::remove_file(&temp);
                    return ctx.error(&archive, &format!("replacing archive: {err}"));
                }
                // the container was rewritten once, so the count that
                // means anything is how many changes it carried
                ctx.files_done = ops.len() as u64;
                ctx.progress(&archive);
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = fs::remove_file(&temp);
                ctx.error(&archive, &err.to_string())?;
                Ok(())
            }
            Err(Aborted) => {
                let _ = fs::remove_file(&temp);
                Err(Aborted)
            }
        }
    })
}

/// Filenames [`spawn_archive_edit`] and the pack jobs treat as tar.
pub fn is_tar_name(name: &str) -> bool {
    TarComp::of(name).is_some()
}

/// What a tar rcmd writes is wrapped in, by its name - every suffix
/// named, so a name nobody taught it is refused rather than written
/// as whatever the last branch happened to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TarComp {
    Plain,
    Gz,
    Xz,
    Bz2,
    Zstd,
}

impl TarComp {
    fn of(name: &str) -> Option<TarComp> {
        const SUFFIXES: [(&str, TarComp); 10] = [
            (".tar", TarComp::Plain),
            (".tar.gz", TarComp::Gz),
            (".tgz", TarComp::Gz),
            (".tar.xz", TarComp::Xz),
            (".txz", TarComp::Xz),
            (".tar.bz2", TarComp::Bz2),
            (".tbz2", TarComp::Bz2),
            (".tbz", TarComp::Bz2),
            (".tar.zst", TarComp::Zstd),
            (".tzst", TarComp::Zstd),
        ];
        SUFFIXES
            .iter()
            .find(|(ext, _)| name.ends_with(ext))
            .map(|&(_, comp)| comp)
    }

    fn named(name: &str) -> io::Result<TarComp> {
        TarComp::of(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{name}: not a tar name rcmd can write"),
            )
        })
    }
}

fn edit_zip(
    ctx: &mut Ctx,
    archive: &Path,
    ops: &[ArchiveOp],
    temp: &Path,
) -> Result<Result<(), io::Error>, Aborted> {
    let mut old = match fs::File::open(archive).and_then(|f| {
        zip::ZipArchive::new(f).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
    }) {
        Ok(zip) => zip,
        Err(err) => return Ok(Err(err)),
    };
    let mut zip = match fs::File::create(temp) {
        Ok(file) => zip::ZipWriter::new(file),
        Err(err) => return Ok(Err(err)),
    };
    let copied = (|| -> io::Result<()> {
        for i in 0..old.len() {
            let member = old
                .by_index_raw(i)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let Some(rel) = member.enclosed_name() else {
                continue;
            };
            let is_dir = member.is_dir();
            let Some(kept) = ArchiveOp::apply(ops, &rel) else {
                continue;
            };
            // a directory member keeps its trailing slash, which is
            // how a zip says it is one
            let name = if is_dir {
                format!("{}/", kept.display())
            } else {
                kept.display().to_string()
            };
            zip.raw_copy_file_rename(member, name)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
        }
        for op in ops {
            if let ArchiveOp::Mkdir(dir) = op {
                let options = zip::write::SimpleFileOptions::default();
                zip.add_directory(dir.display().to_string(), options)
                    .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            }
        }
        Ok(())
    })();
    if ctx.cancelled() {
        return Err(Aborted);
    }
    if let Err(err) = copied {
        return Ok(Err(err));
    }
    match zip.finish() {
        Ok(_) => Ok(Ok(())),
        Err(err) => Ok(Err(io::Error::new(io::ErrorKind::InvalidData, err))),
    }
}

fn edit_tar(
    ctx: &mut Ctx,
    archive: &Path,
    ops: &[ArchiveOp],
    name: &str,
    temp: &Path,
) -> Result<Result<(), io::Error>, Aborted> {
    let mut tar = match TarSink::create(temp, name, None) {
        Ok(sink) => tar::Builder::new(sink),
        Err(err) => return Ok(Err(err)),
    };
    tar.follow_symlinks(false);
    let copied = (|| -> io::Result<()> {
        let mut old = tar::Archive::new(tar_source(archive, name)?);
        for entry in old.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let Some(kept) = ArchiveOp::apply(ops, &path) else {
                continue;
            };
            let mut header = entry.header().clone();
            let kind = header.entry_type();
            match entry.link_name()? {
                Some(link) if kind.is_symlink() || kind.is_hard_link() => {
                    tar.append_link(&mut header, &kept, &link)?;
                }
                _ => tar.append_data(&mut header, &kept, &mut entry)?,
            }
        }
        for op in ops {
            if let ArchiveOp::Mkdir(dir) = op {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Directory);
                header.set_size(0);
                header.set_mode(0o755);
                header.set_cksum();
                tar.append_data(&mut header, dir, &mut io::empty())?;
            }
        }
        Ok(())
    })();
    if ctx.cancelled() {
        return Err(Aborted);
    }
    if let Err(err) = copied {
        return Ok(Err(err));
    }
    match tar.into_inner().and_then(TarSink::finish) {
        Ok(()) => Ok(Ok(())),
        Err(err) => Ok(Err(err)),
    }
}

/// Copy INTO a tar archive (R4): tars cannot append in place across
/// compressors, so the whole archive is rewritten - existing entries
/// stream into a temp file with the same compression, the new trees
/// are appended behind them, and the temp renames over the original.
/// Pack into a tar, plain or compressed as its name says, at `level`
/// (0 to 9) or the format's default.
pub fn spawn_pack_tar(
    sources: Vec<PathBuf>,
    archive: PathBuf,
    inside: PathBuf,
    level: Option<u32>,
) -> JobHandle {
    spawn(move |ctx| {
        let (files, bytes) = scan(&sources);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        let temp = {
            let dir = archive.parent().unwrap_or_else(|| Path::new("."));
            let name = archive.file_name().unwrap_or_default().to_string_lossy();
            dir.join(format!(".{name}.rcmd-{}", std::process::id()))
        };
        match rewrite_tar(ctx, &sources, &archive, &inside, &temp, level) {
            Ok(Ok(())) => {
                if let Err(err) = fs::rename(&temp, &archive) {
                    let _ = fs::remove_file(&temp);
                    return ctx.error(&archive, &format!("replacing archive: {err}"));
                }
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = fs::remove_file(&temp);
                ctx.error(&archive, &err.to_string())?;
                Ok(())
            }
            Err(Aborted) => {
                let _ = fs::remove_file(&temp);
                Err(Aborted)
            }
        }
    })
}

/// The write half of a tar rewrite; `finish` flushes the compressor's
/// trailer explicitly instead of trusting Drop.
pub(super) enum TarSink {
    Plain(fs::File),
    Gz(flate2::write::GzEncoder<fs::File>),
    Xz(liblzma::write::XzEncoder<fs::File>),
    Bz(bzip2::write::BzEncoder<fs::File>),
    /// ruzstd compresses from a reader rather than as a writer, so the
    /// tar goes into a pipe and a thread compresses what comes out.
    Zstd {
        pipe: io::PipeWriter,
        worker: thread::JoinHandle<io::Result<()>>,
    },
}

/// A file that keeps the first error it meets and takes everything
/// after it without a word: ruzstd's compressor has no way to hand a
/// write error back, so it is kept here to be asked about at the end.
struct Recorded {
    file: fs::File,
    err: Option<io::Error>,
}

impl Write for Recorded {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.err.is_none()
            && let Err(err) = self.file.write_all(buf)
        {
            self.err = Some(err);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Write for TarSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            TarSink::Plain(w) => w.write(buf),
            TarSink::Gz(w) => w.write(buf),
            TarSink::Xz(w) => w.write(buf),
            TarSink::Bz(w) => w.write(buf),
            TarSink::Zstd { pipe, .. } => pipe.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            TarSink::Plain(w) => w.flush(),
            TarSink::Gz(w) => w.flush(),
            TarSink::Xz(w) => w.flush(),
            TarSink::Bz(w) => w.flush(),
            TarSink::Zstd { pipe, .. } => pipe.flush(),
        }
    }
}

impl TarSink {
    /// A tar written to `path`, wrapped as `archive_name` says, at
    /// `level` (0 to 9) or each format's default.
    pub(super) fn create(
        path: &Path,
        archive_name: &str,
        level: Option<u32>,
    ) -> io::Result<TarSink> {
        let comp = TarComp::named(archive_name)?;
        let file = fs::File::create(path)?;
        Ok(match comp {
            TarComp::Plain => TarSink::Plain(file),
            TarComp::Gz => TarSink::Gz(flate2::write::GzEncoder::new(
                file,
                level.map_or(flate2::Compression::default(), |l| {
                    flate2::Compression::new(l.min(9))
                }),
            )),
            TarComp::Xz => TarSink::Xz(liblzma::write::XzEncoder::new(
                file,
                level.unwrap_or(6).min(9),
            )),
            TarComp::Bz2 => TarSink::Bz(bzip2::write::BzEncoder::new(
                file,
                level.map_or(bzip2::Compression::default(), |l| {
                    bzip2::Compression::new(l.clamp(1, 9))
                }),
            )),
            TarComp::Zstd => {
                // ruzstd has two levels: stored, and about zstd's 1
                let level = match level {
                    Some(0) => ruzstd::encoding::CompressionLevel::Uncompressed,
                    _ => ruzstd::encoding::CompressionLevel::Fastest,
                };
                let (reader, pipe) = io::pipe()?;
                let worker = thread::spawn(move || {
                    let mut out = Recorded { file, err: None };
                    ruzstd::encoding::compress(reader, &mut out, level);
                    match out.err {
                        Some(err) => Err(err),
                        None => out.file.sync_data(),
                    }
                });
                TarSink::Zstd { pipe, worker }
            }
        })
    }

    pub(super) fn finish(self) -> io::Result<()> {
        match self {
            TarSink::Plain(_) => Ok(()),
            TarSink::Gz(w) => w.finish().map(|_| ()),
            TarSink::Xz(w) => w.finish().map(|_| ()),
            TarSink::Bz(w) => w.finish().map(|_| ()),
            TarSink::Zstd { pipe, worker } => {
                drop(pipe); // the end of the tar, for the compressor
                worker
                    .join()
                    .unwrap_or_else(|_| Err(io::Error::other("the zstd compressor failed")))
            }
        }
    }
}

pub(super) fn tar_source(path: &Path, archive_name: &str) -> io::Result<Box<dyn Read>> {
    let comp = TarComp::named(archive_name)?;
    let file = fs::File::open(path)?;
    Ok(match comp {
        TarComp::Plain => Box::new(file),
        TarComp::Gz => Box::new(flate2::read::GzDecoder::new(file)),
        TarComp::Xz => Box::new(liblzma::read::XzDecoder::new(file)),
        TarComp::Bz2 => Box::new(bzip2::read::BzDecoder::new(file)),
        TarComp::Zstd => Box::new(
            ruzstd::decoding::StreamingDecoder::new(file)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?,
        ),
    })
}

/// Ok(Ok) = temp holds the finished archive; Ok(Err) = fatal io error;
/// Err = cancelled. Per-item problems on the *new* entries go through
/// the ordinary retry/skip dialog inside `tar_tree`.
fn rewrite_tar(
    ctx: &mut Ctx,
    sources: &[PathBuf],
    archive: &Path,
    inside: &Path,
    temp: &Path,
    level: Option<u32>,
) -> Result<Result<(), io::Error>, Aborted> {
    let name = archive
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let mut tar = match TarSink::create(temp, &name, level) {
        Ok(sink) => tar::Builder::new(sink),
        Err(err) => return Ok(Err(err)),
    };
    tar.follow_symlinks(false);
    // stream the existing entries across unchanged (append_data /
    // append_link re-handle long names, so GNU/PAX entries survive)
    let copied = (|| -> io::Result<()> {
        if !archive.exists() {
            return Ok(()); // a new archive, as in the zip above
        }
        let mut old = tar::Archive::new(tar_source(archive, &name)?);
        for entry in old.entries()? {
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let mut header = entry.header().clone();
            let kind = header.entry_type();
            match entry.link_name()? {
                Some(link) if kind.is_symlink() || kind.is_hard_link() => {
                    tar.append_link(&mut header, &path, &link)?;
                }
                _ => tar.append_data(&mut header, &path, &mut entry)?,
            }
        }
        Ok(())
    })();
    if let Err(err) = copied {
        return Ok(Err(err));
    }
    for src in sources {
        if ctx.cancelled() {
            return Err(Aborted);
        }
        let base = src.file_name().unwrap_or_default();
        tar_tree(ctx, &mut tar, src, &inside.join(base))?;
    }
    match tar.into_inner().and_then(TarSink::finish) {
        Ok(()) => Ok(Ok(())),
        Err(err) => Ok(Err(err)),
    }
}

/// Append one tree to the tar builder. Progress and cancel are
/// per-item (unlike the chunked zip path) - the whole temp archive is
/// discarded on cancel, so finer granularity buys nothing.
fn tar_tree(
    ctx: &mut Ctx,
    tar: &mut tar::Builder<TarSink>,
    src: &Path,
    dst_rel: &Path,
) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(entry) = ctx.with_retry(src, || crate::entry::stat(src))? else {
        return Ok(());
    };
    if entry.kind == EntryKind::Dir {
        let _ = ctx.with_retry(src, || tar.append_dir(dst_rel, src))?;
        let Some(names) = read_names(ctx, src)? else {
            return Ok(());
        };
        for name in names {
            tar_tree(ctx, tar, &src.join(&name), &dst_rel.join(&name))?;
        }
        return Ok(());
    }
    ctx.progress(src);
    let done = ctx.with_retry(src, || tar.append_path_with_name(src, dst_rel))?;
    if done.is_some() {
        ctx.files_done += 1;
        if entry.kind == EntryKind::File {
            ctx.bytes_done += entry.size;
        }
        ctx.progress(src);
    }
    Ok(())
}

fn pack_tree(
    ctx: &mut Ctx,
    zip: &mut zip::ZipWriter<fs::File>,
    src: &Path,
    dst_rel: &Path,
    level: Option<u32>,
) -> Result<(), Aborted> {
    if ctx.cancelled() {
        return Err(Aborted);
    }
    let Some(entry) = ctx.with_retry(src, || crate::entry::stat(src))? else {
        return Ok(());
    };
    let rel_name = dst_rel.to_string_lossy().replace('\\', "/");
    let options = zip::write::SimpleFileOptions::default()
        .unix_permissions(if entry.mode == 0 { 0o644 } else { entry.mode })
        .large_file(true);
    // 0 is stored as it is; 1 to 9 is deflate's own scale
    let options = match level {
        Some(0) => options.compression_method(zip::CompressionMethod::Stored),
        Some(level) => options.compression_level(Some(i64::from(level.min(9)))),
        None => options,
    };
    match entry.kind {
        EntryKind::Dir => {
            let _ = zip.add_directory(format!("{rel_name}/"), options);
            let Some(names) = read_names(ctx, src)? else {
                return Ok(());
            };
            for name in names {
                pack_tree(ctx, zip, &src.join(&name), &dst_rel.join(&name), level)?;
            }
            Ok(())
        }
        EntryKind::SymlinkDir | EntryKind::SymlinkFile | EntryKind::SymlinkBroken => {
            ctx.progress(src);
            let target = entry.link_target.clone().unwrap_or_default();
            let done = ctx.with_retry(src, || {
                zip.add_symlink(&rel_name, target.to_string_lossy().as_ref(), options)
                    .map_err(|e| io::Error::other(e.to_string()))
            })?;
            if done.is_some() {
                ctx.files_done += 1;
                ctx.progress(src);
            }
            Ok(())
        }
        EntryKind::File => {
            ctx.progress(src);
            loop {
                if ctx.cancelled() {
                    let _ = zip.abort_file();
                    return Err(Aborted);
                }
                let start = ctx.bytes_done;
                match try_pack_file(ctx, zip, src, &rel_name, options) {
                    Ok(()) => {
                        ctx.files_done += 1;
                        ctx.bytes_done = start + entry.size;
                        ctx.progress(src);
                        return Ok(());
                    }
                    Err(CopyErr::Cancelled) => {
                        let _ = zip.abort_file();
                        return Err(Aborted);
                    }
                    Err(CopyErr::Io(err)) => {
                        let _ = zip.abort_file();
                        ctx.bytes_done = start;
                        match ctx.ask_error(src, err.to_string())? {
                            Decision::Retry => continue,
                            Decision::Skip => return Ok(()),
                        }
                    }
                }
            }
        }
    }
}

fn try_pack_file(
    ctx: &mut Ctx,
    zip: &mut zip::ZipWriter<fs::File>,
    src: &Path,
    rel_name: &str,
    options: zip::write::SimpleFileOptions,
) -> Result<(), CopyErr> {
    let mut input = fs::File::open(src).map_err(CopyErr::Io)?;
    zip.start_file(rel_name, options)
        .map_err(|e| CopyErr::Io(io::Error::other(e.to_string())))?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        if ctx.cancelled() {
            return Err(CopyErr::Cancelled);
        }
        let n = input.read(&mut buf).map_err(CopyErr::Io)?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n]).map_err(CopyErr::Io)?;
        ctx.bytes_done += n as u64;
        ctx.progress(src);
    }
    Ok(())
}
