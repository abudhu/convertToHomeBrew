use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::Instant;

use chrono::Local;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

use crate::app::{AppEntry, JobStatus, Options, WorkerMessage};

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
        match brew_install(&token) {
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

fn brew_install(token: &str) -> Result<(), String> {
    let mut cmd = Command::new("brew");
    cmd.args(["install", "--cask", token]);
    cmd.env("HOMEBREW_NO_AUTO_UPDATE", "1");
    let started = Instant::now();
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let last = stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
            Err(format!(
                "exit {} after {:.1}s: {}",
                out.status.code().unwrap_or(-1),
                started.elapsed().as_secs_f32(),
                last.chars().take(120).collect::<String>()
            ))
        }
        Err(e) => Err(e.to_string()),
    }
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
