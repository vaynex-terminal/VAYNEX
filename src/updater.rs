//! Public updates from GitHub Releases and private updates from a local installer folder.
//! The public app asks for the latest release
//! a little after it starts and every few hours, shows "Update" on the top bar when a newer
//! version is out, and on "Update now" downloads the installer, checks its SHA-256 against the
//! `.sha256` file published with it, starts it silently and closes; the installer puts the new
//! version over the old one and starts it again. Settings, layouts and data stay where they are.
//! Nothing about the user is sent: one anonymous GET to GitHub's public API.

use iced::widget::{button, checkbox, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Task};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const REPO: &str = "vaynex-terminal/VAYNEX";
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const FIRST_CHECK: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub page: String,
    pub installer: String,
    pub installer_name: String,
    pub checksum: Option<String>,
    local: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// Ask GitHub now (`manual`: the Settings button, so "up to date" is said too).
    Check {
        manual: bool,
    },
    Checked {
        manual: bool,
        result: Result<Option<Release>, String>,
    },
    Open,
    Close,
    Skip,
    Install,
    Downloaded(Result<PathBuf, String>),
    Auto(bool),
}

/// What the app must do after an update message.
pub enum Effect {
    None,
    Task(Task<Message>),
    /// The installer started: close the app so it can replace it.
    Exit,
    /// Tell the user (a toast).
    Note(String),
}

#[derive(Default)]
pub struct State {
    pub available: Option<Release>,
    pub open: bool,
    pub status: String,
    pub busy: bool,
    started: Option<Instant>,
    last_check: Option<Instant>,
}

fn marker(name: &str) -> PathBuf {
    data::data_path(Some(name))
}

pub fn auto_enabled() -> bool {
    // asked on every tick: the file is looked at once
    AUTO.load(Ordering::Relaxed)
}

static AUTO: AtomicBool = AtomicBool::new(true);

/// Reads the switch (off when the marker file exists).
pub fn init() {
    AUTO.store(!marker("update-auto-off").exists(), Ordering::Relaxed);
}

fn skipped() -> Option<String> {
    std::fs::read_to_string(marker("update-skip.txt"))
        .ok()
        .map(|s| s.trim().to_owned())
}

/// "v0.10.2" / "0.10.2" as comparable numbers.
pub fn version_key(text: &str) -> Vec<u64> {
    text.trim()
        .trim_start_matches(['v', 'V'])
        .split(['.', '-', '+'])
        .map_while(|part| part.parse::<u64>().ok())
        .collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (a, b) = (version_key(candidate), version_key(current));
    !a.is_empty() && a > b
}

impl State {
    /// The update to show on the top bar (not one the user chose to skip).
    pub fn badge(&self) -> Option<&str> {
        let release = self.available.as_ref()?;
        (skipped().as_deref() != Some(release.version.as_str())).then_some(release.version.as_str())
    }

    /// The periodic check, when due.
    pub fn tick(&mut self, now: Instant) -> Option<Task<Message>> {
        let started = *self.started.get_or_insert(now);
        if self.busy || !auto_enabled() || now.duration_since(started) < FIRST_CHECK {
            return None;
        }
        if self
            .last_check
            .is_some_and(|at| now.duration_since(at) < EVERY)
        {
            return None;
        }
        self.last_check = Some(now);
        self.busy = true;
        Some(Task::perform(fetch_latest(), |result| Message::Checked {
            manual: false,
            result,
        }))
    }

    pub fn update(&mut self, message: Message) -> Effect {
        match message {
            Message::Check { manual } => {
                if self.busy {
                    return Effect::None;
                }
                self.busy = true;
                self.last_check = Some(Instant::now());
                self.status = "Checking for updates…".to_owned();
                Effect::Task(Task::perform(fetch_latest(), move |result| {
                    Message::Checked { manual, result }
                }))
            }
            Message::Checked { manual, result } => {
                self.busy = false;
                match result {
                    Ok(Some(release)) => {
                        self.status =
                            format!("VAYNEX {} is out (you have {CURRENT}).", release.version);
                        let first =
                            self.available.as_ref().map(|r| &r.version) != Some(&release.version);
                        self.available = Some(release);
                        if manual {
                            self.open = true;
                        }
                        if first && !manual && self.badge().is_some() {
                            return Effect::Note(format!(
                                "{} Click Update on the top bar.",
                                self.status
                            ));
                        }
                        Effect::None
                    }
                    Ok(None) => {
                        self.available = None;
                        self.status = format!("VAYNEX {CURRENT} is the latest version.");
                        if manual {
                            Effect::Note(self.status.clone())
                        } else {
                            Effect::None
                        }
                    }
                    Err(error) => {
                        self.status = format!("Could not check for updates: {error}");
                        if manual {
                            Effect::Note(self.status.clone())
                        } else {
                            Effect::None
                        }
                    }
                }
            }
            Message::Open => {
                self.open = self.available.is_some();
                Effect::None
            }
            Message::Close => {
                self.open = false;
                Effect::None
            }
            Message::Skip => {
                if let Some(release) = &self.available {
                    let _ = std::fs::write(marker("update-skip.txt"), &release.version);
                }
                self.open = false;
                Effect::None
            }
            Message::Install => {
                let Some(release) = self.available.clone() else {
                    return Effect::None;
                };
                if self.busy {
                    return Effect::None;
                }
                self.busy = true;
                self.status = if release.local.is_some() {
                    format!("Verifying {}…", release.installer_name)
                } else {
                    format!("Downloading {}…", release.installer_name)
                };
                Effect::Task(Task::perform(download(release), Message::Downloaded))
            }
            Message::Downloaded(result) => {
                self.busy = false;
                match result.and_then(|path| launch(&path)) {
                    Ok(()) => Effect::Exit,
                    Err(error) => {
                        self.status = format!("The update could not be installed: {error}");
                        Effect::Note(self.status.clone())
                    }
                }
            }
            Message::Auto(on) => {
                AUTO.store(on, Ordering::Relaxed);
                let path = marker("update-auto-off");
                if on {
                    let _ = std::fs::remove_file(path);
                } else {
                    let _ = std::fs::write(path, b"off");
                }
                Effect::None
            }
        }
    }

    /// The update window (over everything).
    pub fn view(&self) -> Option<Element<'_, Message>> {
        if !self.open {
            return None;
        }
        let release = self.available.as_ref()?;
        let notes = if release.notes.trim().is_empty() {
            "(no notes)".to_owned()
        } else {
            release.notes.clone()
        };
        let card = container(
            column![
                text(format!("Update available: VAYNEX {}", release.version)).size(16).font(crate::style::UI_BOLD),
                text(format!("You have {CURRENT}. Your settings, layouts, indicators, presets, replay accounts and data stay.")).size(12),
                container(scrollable(text(notes).size(12)).height(Length::Fixed(220.0))).padding(8).style(container::rounded_box),
                text(self.status.clone()).size(12),
                row![
                    button(text("Skip this version").size(12)).padding([5, 10]).style(iced::widget::button::secondary).on_press(Message::Skip),
                    space::horizontal(),
                    button(text("Later").size(12)).padding([5, 12]).style(iced::widget::button::secondary).on_press(Message::Close),
                    button(text(if self.busy { "Preparing…" } else { "Update now" }).size(12.5))
                        .padding([5, 14])
                        .style(iced::widget::button::success)
                        .on_press_maybe((!self.busy).then_some(Message::Install)),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(10)
            .width(460),
        )
        .padding(16)
        .style(crate::style::chart_modal);
        Some(
            container(iced::widget::opaque(card))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .style(|_| container::Style {
                    background: Some(iced::Color::from_rgba8(0, 0, 0, 0.45).into()),
                    ..Default::default()
                })
                .into(),
        )
    }

    /// The Updates part of Settings.
    pub fn settings_section(&self) -> Element<'_, Message> {
        column![
            text(if cfg!(feature = "private") {
                format!(
                    "VAYNEX {CURRENT} · Private build: updates from the installer folder beside the app, else from GitHub"
                )
            } else {
                format!("VAYNEX {CURRENT} · Public updates from GitHub")
            })
            .size(12),
            checkbox(auto_enabled())
                .label("Check for updates automatically")
                .on_toggle(Message::Auto)
                .text_size(12),
            row![
                button(
                    text(if self.busy {
                        "Checking…"
                    } else {
                        "Check for updates"
                    })
                    .size(12)
                )
                .padding([4, 10])
                .on_press_maybe((!self.busy).then_some(Message::Check { manual: true })),
                text(self.status.clone()).size(11.5),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        ]
        .spacing(6)
        .into()
    }
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("VAYNEX-updater/{CURRENT}"))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())
}

/// The latest release if it is newer than this one.
pub async fn fetch_latest() -> Result<Option<Release>, String> {
    fetch_latest_after(CURRENT).await
}

/// The latest release if it is newer than `current`.
async fn fetch_latest_after(current: &str) -> Result<Option<Release>, String> {
    if cfg!(feature = "private") {
        let executable = std::env::current_exe().map_err(|error| error.to_string())?;
        let folder = executable
            .parent()
            .ok_or("cannot locate the installation folder")?
            .join("installer");
        // a private installer put beside the app wins; else the public release on GitHub
        // (it installs over this copy; old chart history is then downloaded once instead of
        // being packed in the program)
        if let Some(release) = latest_private_installer(&folder, current)? {
            return Ok(Some(release));
        }
    }
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let reply = client()?
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if reply.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // no release published yet
    }
    if !reply.status().is_success() {
        return Err(format!("GitHub answered {}", reply.status()));
    }
    let json: serde_json::Value = reply.json().await.map_err(|e| e.to_string())?;
    Ok(parse_release(&json)
        .filter(|r| is_newer(&r.version, current))
        .map(|mut release| {
            if cfg!(feature = "private") {
                release.notes = format!(
                    "Public build from GitHub: installs over this private copy, keeps your data \
                     and charts, and updates from GitHub from then on.\n\n{}",
                    release.notes
                );
            }
            release
        }))
}

fn private_version(name: &str) -> Option<&str> {
    let version = name
        .strip_prefix("VAYNEX-Setup-")?
        .strip_suffix("-private.exe")?;
    numeric_release_version(version).then_some(version)
}

fn numeric_release_version(version: &str) -> bool {
    let parts: Vec<_> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            part.parse::<u64>().is_ok() && part.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn latest_private_installer(
    folder: &std::path::Path,
    current: &str,
) -> Result<Option<Release>, String> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    Ok(entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = private_version(&name)?;
            let checksum = folder.join(format!("{name}.sha256"));
            if !is_newer(version, current)
                || !entry.file_type().ok()?.is_file()
                || !checksum.is_file()
            {
                return None;
            }
            Some(Release {
                version: version.to_owned(),
                notes: "Private installer from the installation folder.".to_owned(),
                page: String::new(),
                installer: String::new(),
                installer_name: name,
                checksum: None,
                local: Some(entry.path()),
            })
        })
        .max_by_key(|release| version_key(&release.version)))
}

pub fn parse_release(json: &serde_json::Value) -> Option<Release> {
    let tag = json.get("tag_name")?.as_str()?;
    let version = tag.trim_start_matches(['v', 'V']);
    if !numeric_release_version(version) {
        return None;
    }
    let assets = json.get("assets")?.as_array()?;
    let asset = |name: &str| {
        let url = format!("https://github.com/{REPO}/releases/download/{tag}/{name}");
        assets.iter().find_map(|asset| {
            (asset.get("name")?.as_str()? == name
                && asset.get("browser_download_url")?.as_str()? == url)
                .then(|| url.clone())
        })
    };
    let installer_name = format!("VAYNEX-Setup-{version}.exe");
    let installer = asset(&installer_name)?;
    let checksum = Some(asset(&format!("{installer_name}.sha256"))?);
    Some(Release {
        version: version.to_owned(),
        notes: json
            .get("body")
            .and_then(|b| b.as_str())
            .unwrap_or_default()
            .to_owned(),
        page: json
            .get("html_url")
            .and_then(|b| b.as_str())
            .unwrap_or_default()
            .to_owned(),
        installer,
        installer_name,
        checksum,
        local: None,
    })
}

/// Verify either channel against its SHA-256 sidecar and stage the exact verified bytes.
async fn download(release: Release) -> Result<PathBuf, String> {
    if let Some(path) = release.local {
        let expected = std::fs::read_to_string(path.with_extension("exe.sha256"))
            .map_err(|error| error.to_string())?;
        let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
        return save_verified_installer(&release.installer_name, &expected, &bytes);
    }
    let client = client()?;
    let Some(checksum_url) = release.checksum.clone() else {
        return Err("the release has no .sha256 file to check the installer against".to_owned());
    };
    let expected = client
        .get(checksum_url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let bytes = client
        .get(&release.installer)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    save_verified_installer(&release.installer_name, &expected, &bytes)
}

fn save_verified_installer(name: &str, checksum: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let expected = checksum
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let actual = sha256_hex(bytes);
    if expected.len() != 64 || actual != expected {
        return Err(
            "the downloaded installer does not match its SHA-256: not installed".to_owned(),
        );
    }
    let dir = marker("updates");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(name);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Start the installer silently; it closes this app, installs and starts the new version.
fn launch(path: &std::path::Path) -> Result<(), String> {
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    installer_command(path, &executable)?
        .spawn()
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn installer_command(installer: &Path, executable: &Path) -> Result<std::process::Command, String> {
    let folder = executable
        .parent()
        .filter(|folder| folder.is_absolute())
        .ok_or("cannot locate the installation folder")?;
    let mut destination = std::ffi::OsString::from("/DIR=");
    destination.push(folder.as_os_str());
    let mut command = std::process::Command::new(installer);
    command
        .args([
            "/SILENT",
            "/SUPPRESSMSGBOXES",
            "/NORESTART",
            "/CLOSEAPPLICATIONS",
            "/RELAUNCH",
        ])
        .arg(destination);
    Ok(command)
}

/// SHA-256 (FIPS 180-4), hex.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn updater_passes_the_running_apps_absolute_folder_as_one_argument() {
        let folder = std::env::temp_dir().join("VAYNEX test installation");
        let command =
            installer_command(Path::new("setup.exe"), &folder.join("vaynex.exe")).unwrap();
        let mut expected = std::ffi::OsString::from("/DIR=");
        expected.push(&folder);
        assert_eq!(command.get_args().last(), Some(expected.as_os_str()));
        assert!(installer_command(Path::new("setup.exe"), Path::new("vaynex.exe")).is_err());
    }

    /// Network check (run by hand): an older copy is offered the GitHub release, private
    /// builds included (no -private installer sits beside the test binary).
    #[test]
    #[ignore = "asks GitHub"]
    fn an_older_copy_is_offered_the_github_release() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let release = runtime
            .block_on(fetch_latest_after("0.12.90"))
            .unwrap()
            .expect("GitHub offers a newer release");
        println!(
            "offered {} {} checksum={:?}",
            release.version, release.installer, release.checksum
        );
        assert!(is_newer(&release.version, "0.12.90"));
        assert!(release.installer.starts_with("https://github.com/"));
        assert!(!release.installer_name.contains("private"));
        assert!(release.checksum.is_some());
    }

    /// Network check (run by hand, with VAYNEX_DATA_PATH set to a test folder): the offered
    /// GitHub installer downloads and passes its SHA-256 check, as the Update button does.
    #[test]
    #[ignore = "downloads the GitHub installer"]
    fn the_offered_github_installer_downloads_and_verifies() {
        assert!(
            std::env::var_os("VAYNEX_DATA_PATH").is_some(),
            "use a test data folder"
        );
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let release = runtime
            .block_on(fetch_latest_after("0.12.90"))
            .unwrap()
            .expect("GitHub offers a newer release");
        let path = runtime.block_on(download(release)).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        println!(
            "staged {} ({} bytes, sha256 {})",
            path.display(),
            bytes.len(),
            sha256_hex(&bytes)
        );
        assert!(bytes.len() > 1_000_000);
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(
            sha256_hex(long),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn versions_compare_and_releases_parse() {
        assert!(is_newer("v0.10.2", "0.10.1"));
        assert!(is_newer("0.11.0", "0.10.9"));
        assert!(!is_newer("v0.10.1", "0.10.1"));
        assert!(!is_newer("0.9.9", "0.10.0"));
        let json = serde_json::json!({
            "tag_name": "v9.9.9",
            "body": "notes",
            "html_url": "https://github.com/vaynex-terminal/VAYNEX/releases/tag/v9.9.9",
            "assets": [
                {"name": "VAYNEX-Setup-9.9.9.exe", "browser_download_url": "https://github.com/vaynex-terminal/VAYNEX/releases/download/v9.9.9/VAYNEX-Setup-9.9.9.exe"},
                {"name": "VAYNEX-Setup-9.9.9.exe.sha256", "browser_download_url": "https://github.com/vaynex-terminal/VAYNEX/releases/download/v9.9.9/VAYNEX-Setup-9.9.9.exe.sha256"}
            ]
        });
        let r = parse_release(&json).expect("parsed");
        assert_eq!(r.version, "9.9.9");
        assert!(r.checksum.is_some());
        // an installer from anywhere else is refused
        let mut bad = json.clone();
        bad["assets"][0]["browser_download_url"] =
            serde_json::json!("https://example.com/VAYNEX-Setup-9.9.9.exe");
        assert!(parse_release(&bad).is_none());
        let mut private = json.clone();
        private["assets"][0]["name"] = serde_json::json!("VAYNEX-Setup-9.9.9-private.exe");
        assert!(parse_release(&private).is_none());
        let mut missing_hash = json;
        missing_hash["assets"].as_array_mut().unwrap().pop();
        assert!(parse_release(&missing_hash).is_none());
        assert_eq!(
            private_version("VAYNEX-Setup-9.9.9-private.exe"),
            Some("9.9.9")
        );
        assert_eq!(private_version("VAYNEX-Setup-9.9.9.exe"), None);
    }
}
