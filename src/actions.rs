use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Instant;

use chrono::Local;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

use crate::app::{AppEntry, JobStatus, Options, WorkerMessage};
use crate::brew;

pub fn run_jobs(tx: Sender<WorkerMessage>, jobs: Vec<(usize, AppEntry)>, opts: Options) {
    let timestamp = Local::now().format("%Y%m%d-%H%M%S").to_string();
    let backup_root = dirs::home_dir()
        .map(|h| h.join("brew-migrate-backups").join(&timestamp))
        .unwrap_or_else(|| PathBuf::from(".brew-migrate-backups").join(&timestamp));

    let mut any_backup = false;

    for (idx, app) in &jobs {
        let send = |status: JobStatus, detail: Option<String>| {
            let _ = tx.send(WorkerMessage::JobUpdate {
                index: *idx,
                status,
                detail,
            });
        };

        let Some(token) = app.cask_token().map(|s| s.to_string()) else {
            send(
                JobStatus::Skipped("no cask token".into()),
                Some("ambiguous or unmatched".into()),
            );
            continue;
        };

        // Pre-flight: ask brew itself whether this cask is already installed.
        // Defends against any matching-logic bug that would otherwise have us
        // trash a perfectly-good .app and then watch `brew install` fail
        // because the source bundle is gone.
        if let Some(version) = brew::installed_version(&token) {
            send(
                JobStatus::Skipped("already installed".into()),
                Some(format!(
                    "brew already manages this cask (version {version}). Run `brew upgrade --cask {}` if you want to update.",
                    brew::short_token(&token)
                )),
            );
            continue;
        }

        if opts.backup {
            send(JobStatus::BackingUp, None);
            let dest = backup_root.join(&token);
            match backup_prefs(app, &dest) {
                Ok(count) if count > 0 => {
                    any_backup = true;
                    send(
                        JobStatus::BackingUp,
                        Some(format!("backed up {count} item(s)")),
                    );
                }
                Ok(_) => send(JobStatus::BackingUp, Some("no prefs found".into())),
                Err(e) => {
                    send(JobStatus::Failed(format!("backup error: {e}")), None);
                    continue;
                }
            }
        }

        send(JobStatus::Quitting, None);
        let _ = quit_app(&app_basename(app));

        send(JobStatus::Trashing, None);
        if let Err(e) = move_to_trash(&app.path) {
            send(JobStatus::Failed(format!("trash failed: {e}")), None);
            continue;
        }

        send(JobStatus::Installing, Some(format!("brew install --cask {token}")));
        match brew_install(&token, &tx, *idx) {
            Ok(()) => send(JobStatus::Done, Some(format!("installed via brew: {token}"))),
            Err(e) => send(
                JobStatus::Failed(format!("brew install failed: {e}")),
                Some("old app is in Trash".into()),
            ),
        }
    }

    let archive = if opts.backup && opts.zip_backups && any_backup && backup_root.exists() {
        let archive_path = backup_root.with_extension("zip");
        match zip_directory(&backup_root, &archive_path) {
            Ok(()) => {
                let _ = std::fs::remove_dir_all(&backup_root);
                Some(archive_path)
            }
            Err(_) => Some(backup_root),
        }
    } else if opts.backup && any_backup && backup_root.exists() {
        Some(backup_root)
    } else {
        None
    };

    let _ = tx.send(WorkerMessage::AllJobsComplete {
        backup_archive: archive,
    });
}

fn app_basename(app: &AppEntry) -> String {
    app.path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| app.display_name.clone())
}

fn quit_app(name: &str) -> std::io::Result<()> {
    let escaped = applescript_escape(name);
    let script = format!(
        r#"
        try
            tell application "{escaped}"
                if it is running then quit
            end tell
        end try
        delay 1
        "#
    );
    run_osascript(&script).map(|_| ())
}

fn move_to_trash(path: &Path) -> std::io::Result<()> {
    let posix = applescript_escape(&path.to_string_lossy());
    let script = format!(r#"tell application "Finder" to delete POSIX file "{posix}""#);
    let out = run_osascript(&script)?;
    if !out.status.success() {
        return Err(std::io::Error::other(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(())
}

fn brew_install(
    token: &str,
    tx: &Sender<WorkerMessage>,
    index: usize,
) -> Result<(), String> {
    let mut cmd = Command::new("brew");
    cmd.args(["install", "--cask", token])
        .env("HOMEBREW_NO_AUTO_UPDATE", "1")
        .env("HOMEBREW_NO_ENV_HINTS", "1")
        .env("HOMEBREW_COLOR", "0")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let started = Instant::now();
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let stdout_handle = stdout.map(|s| {
        let tx = tx.clone();
        thread::spawn(move || stream_lines(s, tx, index))
    });
    let stderr_handle = stderr.map(|s| {
        let tx = tx.clone();
        thread::spawn(move || stream_lines(s, tx, index))
    });

    let status = child.wait().map_err(|e| e.to_string())?;
    if let Some(h) = stdout_handle {
        let _ = h.join();
    }
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }

    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "exit {} after {:.1}s",
            status.code().unwrap_or(-1),
            started.elapsed().as_secs_f32()
        ))
    }
}

/// Read lines from a pipe and forward each to the TUI. We split on both `\n`
/// and `\r` so brew's progress-bar carriage returns don't appear as one
/// monstrously long line.
fn stream_lines<R: Read>(reader: R, tx: Sender<WorkerMessage>, index: usize) {
    let mut buf = BufReader::new(reader);
    let mut chunk = Vec::with_capacity(256);
    loop {
        chunk.clear();
        let n = match read_until_any(&mut buf, b"\n\r", &mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }
        // strip the delimiter
        if matches!(chunk.last(), Some(b'\n' | b'\r')) {
            chunk.pop();
        }
        if chunk.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(&strip_ansi(&chunk)).to_string();
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        let _ = tx.send(WorkerMessage::JobOutput {
            index,
            line: trimmed.to_string(),
        });
    }
}

fn read_until_any<R: BufRead>(
    reader: &mut R,
    delims: &[u8],
    out: &mut Vec<u8>,
) -> std::io::Result<usize> {
    let mut total = 0;
    loop {
        let (done, used) = {
            let available = match reader.fill_buf() {
                Ok([]) => return Ok(total),
                Ok(b) => b,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            match available.iter().position(|b| delims.contains(b)) {
                Some(i) => {
                    out.extend_from_slice(&available[..=i]);
                    (true, i + 1)
                }
                None => {
                    out.extend_from_slice(available);
                    (false, available.len())
                }
            }
        };
        reader.consume(used);
        total += used;
        if done {
            return Ok(total);
        }
    }
}

/// Strip CSI / OSC ANSI escape sequences so the TUI never has to paint raw
/// terminal control codes.
fn strip_ansi(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        if input[i] == 0x1b && i + 1 < input.len() {
            match input[i + 1] {
                b'[' => {
                    i += 2;
                    while i < input.len() && !(0x40..=0x7e).contains(&input[i]) {
                        i += 1;
                    }
                    if i < input.len() {
                        i += 1;
                    }
                    continue;
                }
                b']' => {
                    i += 2;
                    while i < input.len() && input[i] != 0x07 && input[i] != 0x1b {
                        i += 1;
                    }
                    if i < input.len() {
                        i += 1;
                    }
                    continue;
                }
                _ => {
                    i += 2;
                    continue;
                }
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn run_osascript(script: &str) -> std::io::Result<std::process::Output> {
    Command::new("osascript").arg("-e").arg(script).output()
}

fn applescript_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn backup_prefs(app: &AppEntry, dest: &Path) -> std::io::Result<usize> {
    let home = dirs::home_dir().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no home directory")
    })?;
    let mut targets: Vec<PathBuf> = Vec::new();
    if let Some(bid) = &app.bundle_id {
        targets.push(home.join("Library/Preferences").join(format!("{bid}.plist")));
        targets.push(home.join("Library/Application Support").join(bid));
        targets.push(home.join("Library/Containers").join(bid));
        targets.push(home.join("Library/Group Containers").join(bid));
        targets.push(home.join("Library/HTTPStorages").join(bid));
        targets.push(
            home.join("Library/Saved Application State")
                .join(format!("{bid}.savedState")),
        );
    }
    targets.push(home.join("Library/Application Support").join(&app.display_name));

    std::fs::create_dir_all(dest)?;
    let mut count = 0usize;
    for src in targets {
        if !src.exists() {
            continue;
        }
        let target = dest.join(src.file_name().unwrap_or_default());
        if src.is_dir() {
            copy_dir(&src, &target)?;
        } else {
            std::fs::copy(&src, &target)?;
        }
        count += 1;
    }
    Ok(count)
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in WalkDir::new(src).follow_links(false) {
        let entry = entry.map_err(std::io::Error::other)?;
        let rel = entry.path().strip_prefix(src).unwrap();
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            std::fs::create_dir_all(&target)?;
        } else if entry.file_type().is_file() {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let _ = std::fs::copy(entry.path(), &target);
        }
    }
    Ok(())
}

fn zip_directory(src: &Path, dest: &Path) -> std::io::Result<()> {
    let file = File::create(dest)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o644);
    for entry in WalkDir::new(src).follow_links(false) {
        let entry = entry.map_err(std::io::Error::other)?;
        let rel = match entry.path().strip_prefix(src) {
            Ok(r) if !r.as_os_str().is_empty() => r,
            _ => continue,
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if entry.file_type().is_dir() {
            zip.add_directory(format!("{rel_str}/"), opts)
                .map_err(std::io::Error::other)?;
        } else if entry.file_type().is_file() {
            zip.start_file(&rel_str, opts)
                .map_err(std::io::Error::other)?;
            let mut f = File::open(entry.path())?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf)?;
            zip.write_all(&buf)?;
        }
    }
    zip.finish()
        .map_err(std::io::Error::other)?;
    Ok(())
}
