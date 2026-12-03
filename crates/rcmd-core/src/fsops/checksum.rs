//! Checksum files: written for a selection, and verified.

use super::*;

/// Write a `sha256sum`-format checksum file for `paths` - one
/// `hash  name` line each, the names relative to `dir` so the file can
/// be checked next to what it describes, as `sha256sum -c` would.
pub fn spawn_checksums(dir: PathBuf, paths: Vec<PathBuf>, out: PathBuf) -> JobHandle {
    spawn(move |ctx| {
        let (files, bytes) = scan(&paths);
        let _ = ctx.tx.send(JobEvent::Total { files, bytes });
        let mut lines = String::new();
        for path in &paths {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            for file in files_under(path) {
                if ctx.cancelled() {
                    return Err(Aborted);
                }
                ctx.progress(&file);
                match sha256_file(&file) {
                    Ok(hash) => {
                        let name = relative_to(&file, &dir).unwrap_or_else(|| file.clone());
                        lines.push_str(&format!("{hash}  {}\n", name.display()));
                        ctx.files_done += 1;
                        ctx.bytes_done += fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
                        ctx.progress(&file);
                    }
                    Err(err) => ctx.error(&file, &err.to_string())?,
                }
            }
        }
        if let Err(err) = fs::write(&out, lines) {
            ctx.error(&out, &err.to_string())?;
        }
        Ok(())
    })
}

/// Check a `sha256sum`-format file: every line is hashed again and
/// compared. `files_done` counts the ones that matched and `skipped`
/// the ones that did not - a missing file counts as not matching,
/// because it does not.
pub fn spawn_verify_checksums(dir: PathBuf, sums: PathBuf) -> JobHandle {
    spawn(move |ctx| {
        let text = match fs::read_to_string(&sums) {
            Ok(text) => text,
            Err(err) => return ctx.error(&sums, &err.to_string()),
        };
        let lines: Vec<(String, String)> = text
            .lines()
            .filter_map(|line| line.split_once("  "))
            .map(|(hash, name)| (hash.trim().to_lowercase(), name.trim().to_string()))
            .collect();
        let _ = ctx.tx.send(JobEvent::Total {
            files: lines.len() as u64,
            bytes: 0,
        });
        for (want, name) in lines {
            if ctx.cancelled() {
                return Err(Aborted);
            }
            let path = dir.join(&name);
            ctx.progress(&path);
            match sha256_file(&path) {
                Ok(have) if have == want => ctx.files_done += 1,
                _ => ctx.skipped += 1,
            }
            ctx.progress(&path);
        }
        Ok(())
    })
}

/// Every regular file under a path, the path itself if it is one.
fn files_under(path: &Path) -> Vec<PathBuf> {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return Vec::new();
    };
    if meta.is_file() {
        return vec![path.to_path_buf()];
    }
    if !meta.is_dir() {
        return Vec::new(); // a symlink is not a file to checksum
    }
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(path) {
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            out.extend(files_under(&path));
        }
    }
    out
}

/// The SHA-256 of a file, lowercase hex - what `sha256sum` writes.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
