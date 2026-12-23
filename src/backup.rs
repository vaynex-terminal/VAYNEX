//! Backup / restore of the trader's own work: layouts and drawings (saved-state.json), alert
//! channels, indicator scripts, footprint presets, replay accounts / journal / sessions and
//! small settings files. Caches and recorded market data are left out (they rebuild).
//!
//! A restore is staged in `restore-pending/` and applied at the next start, before the saved
//! state is read: the running app would otherwise write its own state over it on exit. The
//! files it replaces are zipped to `backups/before-restore-<time>.zip` first.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MANIFEST: &str = "vaynex-backup.json";
const PENDING_DIR: &str = "restore-pending";
const LOCAL_DIR: &str = "backups";
const SETTINGS_FILE: &str = "backup-settings.json";
/// Daily automatic backups kept in the chosen folder.
const AUTO_KEEP: usize = 7;

/// Files of the data folder that hold the trader's work and settings.
const FILES: &[&str] = &[
    "saved-state.json",
    "telegram.json",
    "alert_channels.json",
    "broker-day.txt",
    "oi-settings.json",
    "indicator-opacity",
    "order-flow-panel",
    "indicator-favorites.txt",
    "drawing-favorites.txt",
    "drawing-styles.json",
    "bookmap-source-path.txt",
    "replay-accounts.json",
    "replay-journal.csv",
    "replay-execution.csv",
];
/// Folders copied whole (user scripts, presets, replay sessions).
const DIRS: &[&str] = &["indicators", "footprint-presets", "replay-sessions"];

fn data_dir() -> PathBuf {
    data::data_path(None)
}

/// Every backed-up file as (path inside the zip, path on disk).
fn collect(root: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for name in FILES {
        let path = root.join(name);
        if path.is_file() {
            out.push(((*name).to_string(), path));
        }
    }
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else if let Ok(relative) = path.strip_prefix(root) {
                let name = relative
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((name, path));
            }
        }
    }
    for name in DIRS {
        walk(root, &root.join(name), &mut out);
    }
    out
}

/// Zip the trader's files of `root` into `dest`; returns how many files went in.
fn write_zip(root: &Path, dest: &Path) -> Result<usize, String> {
    let files = collect(root);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = dest.with_extension("zip.part");
    let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let manifest = serde_json::json!({
        "app": "VAYNEX",
        "version": env!("CARGO_PKG_VERSION"),
        "created_ms": exchange::clock::now_ms(),
        "files": files.len(),
    });
    zip.start_file(MANIFEST, options)
        .map_err(|e| e.to_string())?;
    zip.write_all(manifest.to_string().as_bytes())
        .map_err(|e| e.to_string())?;
    for (name, path) in &files {
        let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
        zip.start_file(name.as_str(), options)
            .map_err(|e| e.to_string())?;
        zip.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    Ok(files.len())
}

/// Back up now into `dest` (a .zip the trader picked).
pub fn create(dest: &Path) -> Result<usize, String> {
    write_zip(&data_dir(), dest)
}

/// A file name like `VAYNEX-backup-2026-12-07-2130.zip`.
pub fn default_name() -> String {
    format!(
        "VAYNEX-backup-{}.zip",
        chrono::Local::now().format("%Y-%m-%d-%H%M")
    )
}

/// Check `zip` is a VAYNEX backup and stage it for the next start. The current files are
/// zipped to `backups/before-restore-<time>.zip` first. Returns the files staged.
pub fn stage_restore(zip_path: &Path) -> Result<usize, String> {
    stage_restore_in(&data_dir(), zip_path)
}

fn stage_restore_in(root: &Path, zip_path: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|_| "not a zip file".to_string())?;
    if archive.by_name(MANIFEST).is_err() {
        return Err("this zip is not a VAYNEX backup".to_string());
    }
    let safety = root.join(LOCAL_DIR).join(format!(
        "before-restore-{}.zip",
        chrono::Local::now().format("%Y-%m-%d-%H%M%S")
    ));
    write_zip(root, &safety)?;
    let pending = root.join(PENDING_DIR);
    let _ = std::fs::remove_dir_all(&pending);
    let mut staged = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).map_err(|e| e.to_string())?;
        // only plain relative paths: never outside the data folder
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        if entry.is_dir() || relative == Path::new(MANIFEST) {
            continue;
        }
        let allowed = relative
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .is_some_and(|first| FILES.contains(&first.as_str()) || DIRS.contains(&first.as_str()));
        if !allowed {
            continue;
        }
        let target = pending.join(&relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
        staged += 1;
    }
    if staged == 0 {
        let _ = std::fs::remove_dir_all(&pending);
        return Err("the backup holds no VAYNEX files".to_string());
    }
    Ok(staged)
}

/// At start, before the saved state is read: move a staged restore into place.
pub fn apply_pending_restore() {
    apply_pending_in(&data_dir());
}

fn apply_pending_in(root: &Path) {
    let pending = root.join(PENDING_DIR);
    if !pending.is_dir() {
        return;
    }
    // the restored folders replace the current ones whole
    for name in DIRS {
        if pending.join(name).is_dir() {
            let _ = std::fs::remove_dir_all(root.join(name));
        }
    }
    for (name, path) in collect(&pending) {
        let target = root.join(&name);
        if let Some(parent) = target.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::copy(&path, &target) {
            log::error!("restore: {name}: {err}");
        }
    }
    // a restored saved-state replaces the last good copy too, so it is the one read
    let _ = std::fs::remove_file(root.join("saved-state.previous.json"));
    let _ = std::fs::remove_dir_all(&pending);
    log::info!("restore applied");
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct AutoSettings {
    /// Folder for the daily automatic backup (a cloud-synced folder keeps it off this PC).
    pub folder: Option<PathBuf>,
}

pub fn auto_settings() -> AutoSettings {
    std::fs::read_to_string(data::data_path(Some(SETTINGS_FILE)))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn set_auto_folder(folder: Option<PathBuf>) {
    let settings = AutoSettings { folder };
    if let Ok(text) = serde_json::to_string_pretty(&settings)
        && let Err(err) = std::fs::write(data::data_path(Some(SETTINGS_FILE)), text)
    {
        log::error!("backup settings: {err}");
    }
}

/// Once a day: a backup into the chosen folder (the last 7 kept). Returns the file written.
pub fn auto_backup_if_due() -> Option<PathBuf> {
    let folder = auto_settings().folder?;
    auto_backup_in(&data_dir(), &folder, chrono::Local::now().date_naive())
}

fn auto_backup_in(root: &Path, folder: &Path, today: chrono::NaiveDate) -> Option<PathBuf> {
    let name = format!("VAYNEX-auto-{}.zip", today.format("%Y-%m-%d"));
    let dest = folder.join(&name);
    if dest.exists() {
        return None;
    }
    if let Err(err) = write_zip(root, &dest) {
        log::error!("auto backup: {err}");
        return None;
    }
    let mut old: Vec<PathBuf> = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("VAYNEX-auto-") && n.ends_with(".zip"))
        })
        .collect();
    old.sort();
    while old.len() > AUTO_KEEP {
        let _ = std::fs::remove_file(old.remove(0));
    }
    Some(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vaynex-backup-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn backup_then_restore_brings_the_files_back_and_keeps_a_safety_copy() {
        let root = temp("root");
        std::fs::write(root.join("saved-state.json"), "{\"layout\":1}").unwrap();
        std::fs::create_dir_all(root.join("indicators")).unwrap();
        std::fs::write(root.join("indicators/mine.ind"), "script").unwrap();
        // caches stay out
        std::fs::create_dir_all(root.join("kline_cache")).unwrap();
        std::fs::write(root.join("kline_cache/x.bin"), "cache").unwrap();

        let zip = root.join("out/b.zip");
        assert_eq!(write_zip(&root, &zip).unwrap(), 2);

        std::fs::write(root.join("saved-state.json"), "{\"layout\":2}").unwrap();
        std::fs::write(root.join("saved-state.previous.json"), "{}").unwrap();
        std::fs::write(root.join("indicators/other.ind"), "new").unwrap();
        assert_eq!(stage_restore_in(&root, &zip).unwrap(), 2);
        // nothing changes until the next start
        assert_eq!(
            std::fs::read_to_string(root.join("saved-state.json")).unwrap(),
            "{\"layout\":2}"
        );
        apply_pending_in(&root);
        assert_eq!(
            std::fs::read_to_string(root.join("saved-state.json")).unwrap(),
            "{\"layout\":1}"
        );
        assert!(root.join("indicators/mine.ind").is_file());
        assert!(!root.join("indicators/other.ind").exists());
        assert!(!root.join("saved-state.previous.json").exists());
        assert!(!root.join(PENDING_DIR).exists());
        let safety = std::fs::read_dir(root.join(LOCAL_DIR)).unwrap().count();
        assert_eq!(safety, 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_zip_without_the_manifest_is_refused() {
        let root = temp("refuse");
        let zip = root.join("x.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        writer
            .start_file("saved-state.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"{}").unwrap();
        writer.finish().unwrap();
        assert!(stage_restore_in(&root, &zip).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_backup_runs_once_a_day_and_keeps_seven() {
        let root = temp("auto-root");
        let folder = temp("auto-folder");
        std::fs::write(root.join("saved-state.json"), "{}").unwrap();
        let day = |d: u32| chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        for d in 1..=9 {
            assert!(auto_backup_in(&root, &folder, day(d)).is_some());
        }
        assert!(auto_backup_in(&root, &folder, day(9)).is_none());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), AUTO_KEEP);
        assert!(!folder.join("VAYNEX-auto-2026-12-01.zip").exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
