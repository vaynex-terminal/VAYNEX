//! Alert sounds: six built-in sounds made in code (so they work on any PC, no files), or the
//! trader's own mp3 / wav / ogg / flac copied into the data folder (`alert_sounds/`). Played on
//! a background thread; a missing or broken file falls back to the Chime and says why.

use rodio::Source as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};

const RATE: u32 = 44_100;
pub const SOUNDS_DIR: &str = "alert_sounds";
pub const EXTENSIONS: [&str; 4] = ["mp3", "wav", "ogg", "flac"];
/// Larger files are refused (an alert sound is a few seconds).
const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// Only the first seconds of a long file are kept.
const MAX_SECONDS: u32 = 15;

/// Sound ids: a built-in name, `file:<name in alert_sounds>`, `windows` (the notification's
/// own sound) or `none`.
pub const DEFAULT_ALERT: &str = "chime";
pub const DEFAULT_NEWS: &str = "ding";
pub const WINDOWS: &str = "windows";
pub const NONE: &str = "none";

pub const BUILT_IN: [(&str, &str); 6] = [
    ("chime", "Chime"),
    ("bell", "Bell"),
    ("ding", "Ding"),
    ("beep", "Beep"),
    ("alarm", "Alarm"),
    ("pop", "Soft pop"),
];

/// A sound file the trader imported (the copy in the data folder).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Imported {
    /// Shown in the list (the original file name without its extension).
    pub name: String,
    /// File name inside `alert_sounds/`.
    pub file: String,
}

impl Imported {
    pub fn id(&self) -> String {
        format!("file:{}", self.file)
    }
}

/// One entry of the sound list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

impl std::fmt::Display for Choice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// Built-in sounds, then the imported ones, then the Windows sound and silence.
pub fn choices(imported: &[Imported]) -> Vec<Choice> {
    let mut list: Vec<Choice> = BUILT_IN
        .iter()
        .map(|(id, label)| Choice {
            id: (*id).to_owned(),
            label: (*label).to_owned(),
        })
        .collect();
    list.extend(imported.iter().map(|i| Choice {
        id: i.id(),
        label: format!("♪ {}", i.name),
    }));
    list.push(Choice {
        id: WINDOWS.to_owned(),
        label: "Windows notification sound".to_owned(),
    });
    list.push(Choice {
        id: NONE.to_owned(),
        label: "No sound".to_owned(),
    });
    list
}

pub fn sounds_dir() -> PathBuf {
    data::data_path(Some(SOUNDS_DIR))
}

// ---- the built-in sounds -----------------------------------------------------------------

fn tone(
    out: &mut [f32],
    start: f32,
    freq: f32,
    seconds: f32,
    decay: f32,
    gain: f32,
    partials: &[(f32, f32)],
) {
    let first = (start * RATE as f32) as usize;
    let count = (seconds * RATE as f32) as usize;
    for i in 0..count {
        let Some(slot) = out.get_mut(first + i) else {
            break;
        };
        let t = i as f32 / RATE as f32;
        let attack = (t / 0.004).min(1.0);
        let envelope = attack * (-t * decay).exp();
        let mut value = (std::f32::consts::TAU * freq * t).sin();
        for (ratio, level) in partials {
            value += level * (std::f32::consts::TAU * freq * ratio * t).sin();
        }
        *slot += gain * envelope * value;
    }
}

fn normalized(mut samples: Vec<f32>) -> Vec<f32> {
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 0.0 {
        for s in &mut samples {
            *s *= 0.8 / peak;
        }
    }
    // a soft end, never a click
    let fade = (RATE as usize / 100).min(samples.len());
    let len = samples.len();
    for i in 0..fade {
        samples[len - 1 - i] *= i as f32 / fade as f32;
    }
    samples
}

/// Mono samples at 44.1 kHz of a built-in sound (None: not a built-in name).
pub fn synth(id: &str) -> Option<Vec<f32>> {
    let seconds = |s: f32| vec![0.0f32; (s * RATE as f32) as usize];
    let samples = match id {
        "chime" => {
            let mut out = seconds(1.3);
            tone(&mut out, 0.0, 1046.5, 1.0, 4.0, 1.0, &[(2.0, 0.25)]);
            tone(&mut out, 0.16, 1568.0, 1.1, 3.5, 0.9, &[(2.0, 0.2)]);
            out
        }
        "bell" => {
            let mut out = seconds(1.8);
            tone(
                &mut out,
                0.0,
                660.0,
                1.8,
                2.2,
                1.0,
                &[(2.0, 0.5), (2.76, 0.35), (5.4, 0.15)],
            );
            out
        }
        "ding" => {
            let mut out = seconds(0.8);
            tone(&mut out, 0.0, 1760.0, 0.8, 6.0, 1.0, &[(2.0, 0.2)]);
            out
        }
        "beep" => {
            let mut out = seconds(0.4);
            for start in [0.0, 0.2] {
                // a softened square wave, held then cut
                let first = (start * RATE as f32) as usize;
                for i in 0..(0.12 * RATE as f32) as usize {
                    let t = i as f32 / RATE as f32;
                    let edge = (t / 0.005).min(1.0).min((0.12 - t) / 0.005);
                    let p = std::f32::consts::TAU * 1000.0 * t;
                    out[first + i] += edge * (p.sin() + (3.0 * p).sin() / 3.0);
                }
            }
            out
        }
        "alarm" => {
            let mut out = seconds(1.25);
            for k in 0..8 {
                let freq = if k % 2 == 0 { 880.0 } else { 660.0 };
                tone(
                    &mut out,
                    k as f32 * 0.15,
                    freq,
                    0.14,
                    1.0,
                    1.0,
                    &[(3.0, 0.3)],
                );
            }
            out
        }
        "pop" => {
            let len = (0.12 * RATE as f32) as usize;
            let mut phase = 0.0f32;
            (0..len)
                .map(|i| {
                    let t = i as f32 / RATE as f32;
                    let freq = 700.0 - 4000.0 * t;
                    phase += std::f32::consts::TAU * freq.max(150.0) / RATE as f32;
                    (t / 0.003).min(1.0) * (-t * 35.0).exp() * phase.sin()
                })
                .collect()
        }
        _ => return None,
    };
    Some(normalized(samples))
}

// ---- files --------------------------------------------------------------------------------

/// Decode a sound file (its first seconds) into (channels, rate, samples).
fn decode(path: &Path) -> Result<(u16, u32, Vec<f32>), String> {
    let file = std::fs::File::open(path).map_err(|_| "the sound file is missing".to_owned())?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut builder = rodio::Decoder::builder()
        .with_data(std::io::BufReader::new(file))
        .with_byte_len(len)
        .with_seekable(true);
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        builder = builder.with_hint(&ext.to_ascii_lowercase());
    }
    let decoder = builder
        .build()
        .map_err(|_| "the sound file cannot be read (broken or not audio)".to_owned())?;
    let channels = decoder.channels().get();
    let rate = decoder.sample_rate().get();
    let keep = rate as usize * channels as usize * MAX_SECONDS as usize;
    let samples: Vec<f32> = decoder.take(keep).collect();
    if samples.is_empty() {
        return Err("the sound file has no sound in it".to_owned());
    }
    Ok((channels, rate, samples))
}

/// Copy a sound file into `dir` (checked first), named so it never overwrites another.
pub fn import_into(source: &Path, dir: &Path) -> Result<Imported, String> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .filter(|e| EXTENSIONS.contains(&e.as_str()))
        .ok_or_else(|| "pick an mp3, wav, ogg or flac file".to_owned())?;
    let size = std::fs::metadata(source)
        .map_err(|_| "the file cannot be opened".to_owned())?
        .len();
    if size > MAX_FILE_BYTES {
        return Err("the file is too large for an alert sound (over 20 MB)".to_owned());
    }
    decode(source)?;
    let name: String = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("sound")
        .chars()
        .filter(|c| !c.is_control())
        .take(40)
        .collect();
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    std::fs::create_dir_all(dir).map_err(|_| "cannot write to the data folder".to_owned())?;
    let mut file = format!("{safe}.{ext}");
    for n in 2.. {
        if !dir.join(&file).exists() {
            break;
        }
        file = format!("{safe}-{n}.{ext}");
    }
    std::fs::copy(source, dir.join(&file))
        .map_err(|_| "could not copy the file into the data folder".to_owned())?;
    Ok(Imported {
        name: if name.trim().is_empty() {
            "sound".to_owned()
        } else {
            name
        },
        file,
    })
}

/// "Import sound…": the file dialog, then the copy (run as a task, off the UI thread).
pub async fn pick_and_import() -> Option<Result<Imported, String>> {
    let handle = rfd::AsyncFileDialog::new()
        .set_title("Import alert sound")
        .add_filter("Sound (mp3, wav, ogg, flac)", &EXTENSIONS)
        .pick_file()
        .await?;
    let source = handle.path().to_path_buf();
    Some(
        tokio::task::spawn_blocking(move || import_into(&source, &sounds_dir()))
            .await
            .unwrap_or_else(|_| Err("the import stopped unexpectedly".to_owned())),
    )
}

/// Delete an imported sound's copy (the list entry is removed by the caller).
pub fn remove_file(file: &str) {
    if file.contains(['/', '\\']) || file.contains("..") {
        return;
    }
    let _ = std::fs::remove_file(sounds_dir().join(file));
}

// ---- playing -----------------------------------------------------------------------------

struct Play {
    id: String,
    volume: f32,
}

fn last_error() -> &'static Mutex<Option<String>> {
    static ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    ERROR.get_or_init(Default::default)
}

/// Why the last sound could not be played as chosen (shown under the sound list).
pub fn error() -> Option<String> {
    last_error().lock().ok().and_then(|e| e.clone())
}

/// Forget the last problem (the sound it was about was removed).
pub fn clear_error() {
    set_error(None);
}

fn set_error(error: Option<String>) {
    if let Ok(mut e) = last_error().lock() {
        *e = error;
    }
}

fn player() -> &'static Mutex<Sender<Play>> {
    static PLAYER: OnceLock<Mutex<Sender<Play>>> = OnceLock::new();
    PLAYER.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new()
            .name("vaynex-alert-sound".into())
            .spawn(move || run(rx));
        Mutex::new(tx)
    })
}

/// Play a sound by id at `volume` (0–100), without waiting. `windows` / `none` play nothing here.
pub fn play(id: &str, volume: u8) {
    if id == WINDOWS || id == NONE || volume == 0 || cfg!(test) {
        return;
    }
    if let Ok(tx) = player().lock() {
        let _ = tx.send(Play {
            id: id.to_owned(),
            volume: f32::from(volume.min(100)) / 100.0,
        });
    }
}

fn buffer(channels: u16, rate: u32, samples: Vec<f32>) -> Option<rodio::buffer::SamplesBuffer> {
    Some(rodio::buffer::SamplesBuffer::new(
        std::num::NonZero::new(channels)?,
        std::num::NonZero::new(rate)?,
        samples,
    ))
}

/// The sound to play for an id: built-in, or the imported file (Chime when it fails).
fn load(id: &str) -> Result<rodio::buffer::SamplesBuffer, (String, rodio::buffer::SamplesBuffer)> {
    let chime =
        || buffer(1, RATE, synth(DEFAULT_ALERT).unwrap_or_default()).expect("mono 44.1 kHz");
    if let Some(samples) = synth(id) {
        return buffer(1, RATE, samples).ok_or_else(|| (String::new(), chime()));
    }
    let Some(file) = id.strip_prefix("file:") else {
        return Err(("unknown sound, playing the Chime".to_owned(), chime()));
    };
    match decode(&sounds_dir().join(file)).map(|(c, r, s)| buffer(c, r, s)) {
        Ok(Some(buffer)) => Ok(buffer),
        Ok(None) => Err((
            "the sound file cannot be read; playing the Chime".to_owned(),
            chime(),
        )),
        Err(err) => Err((format!("{err}; playing the Chime"), chime())),
    }
}

fn run(rx: Receiver<Play>) {
    let mut sink: Option<rodio::MixerDeviceSink> = None;
    let mut cache: HashMap<String, rodio::buffer::SamplesBuffer> = HashMap::new();
    for play in rx {
        if sink.is_none() {
            match rodio::DeviceSinkBuilder::open_default_sink() {
                Ok(mut opened) => {
                    opened.log_on_drop(false);
                    sink = Some(opened);
                }
                Err(err) => {
                    log::warn!("alert sound: no audio output: {err}");
                    set_error(Some("no audio output device".to_owned()));
                    continue;
                }
            }
        }
        let buffer = match cache.get(&play.id) {
            Some(buffer) => buffer.clone(),
            None => match load(&play.id) {
                Ok(buffer) => {
                    set_error(None);
                    // files are read again next time (the trader may replace them)
                    if !play.id.starts_with("file:") {
                        cache.insert(play.id.clone(), buffer.clone());
                    }
                    buffer
                }
                Err((err, fallback)) => {
                    log::warn!("alert sound: {err}");
                    set_error(Some(err));
                    fallback
                }
            },
        };
        if let Some(sink) = &sink {
            sink.mixer().add(buffer.amplify(play.volume));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("vaynex-sound-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A 16-bit mono WAV of the samples.
    fn wav(samples: &[f32]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&RATE.to_le_bytes());
        out.extend_from_slice(&(RATE * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in samples {
            out.extend_from_slice(&((s * 32767.0) as i16).to_le_bytes());
        }
        out
    }

    #[test]
    fn built_in_sounds_are_short_and_never_clip() {
        for (id, _) in BUILT_IN {
            let samples = synth(id).unwrap();
            let seconds = samples.len() as f32 / RATE as f32;
            assert!(seconds > 0.05 && seconds < 2.0, "{id}: {seconds} s");
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!(peak > 0.5 && peak <= 0.81, "{id}: peak {peak}");
            assert!(samples.last().unwrap().abs() < 0.01, "{id}: ends softly");
        }
        assert!(synth("nope").is_none());
    }

    #[test]
    fn the_list_has_built_ins_imported_and_silence() {
        let imported = [Imported {
            name: "my horn".to_owned(),
            file: "my_horn.mp3".to_owned(),
        }];
        let list = choices(&imported);
        assert_eq!(list.len(), 6 + 1 + 2);
        assert_eq!(list[6].id, "file:my_horn.mp3");
        assert_eq!(list.last().unwrap().id, NONE);
    }

    #[test]
    fn import_copies_a_good_file_and_refuses_bad_ones() {
        let dir = temp_dir("import");
        let into = dir.join("alert_sounds");
        let good = dir.join("My Ding!.wav");
        std::fs::write(&good, wav(&synth("ding").unwrap())).unwrap();
        let first = import_into(&good, &into).unwrap();
        assert_eq!(first.name, "My Ding!");
        assert_eq!(first.file, "My_Ding_.wav");
        assert!(into.join(&first.file).exists());
        // the original can go away: the copy stays
        let second = import_into(&good, &into).unwrap();
        assert_eq!(second.file, "My_Ding_-2.wav", "never overwrites");
        std::fs::remove_file(&good).unwrap();
        assert!(decode(&into.join(&first.file)).is_ok());

        let broken = dir.join("broken.mp3");
        std::fs::write(&broken, b"this is not audio at all").unwrap();
        assert!(import_into(&broken, &into).is_err());
        let text = dir.join("notes.txt");
        std::fs::write(&text, b"x").unwrap();
        assert_eq!(
            import_into(&text, &into).unwrap_err(),
            "pick an mp3, wav, ogg or flac file"
        );
        assert!(decode(&dir.join("missing.wav")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
