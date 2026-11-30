//! Save chart image: a chart's part of a window screenshot written as a PNG to
//! `Pictures\VAYNEX`, named after the chart and the time.

use std::path::PathBuf;

/// Crops `shot` to `bounds` (logical pixels) and writes it; returns the file.
pub fn save(
    shot: &iced::window::Screenshot,
    bounds: iced::Rectangle,
    name: &str,
) -> Result<PathBuf, String> {
    let scale = shot.scale_factor.max(0.1);
    let x = (bounds.x * scale).round().max(0.0) as u32;
    let y = (bounds.y * scale).round().max(0.0) as u32;
    let width = ((bounds.width * scale).round() as u32).min(shot.size.width.saturating_sub(x));
    let height = ((bounds.height * scale).round() as u32).min(shot.size.height.saturating_sub(y));
    let region = iced::Rectangle {
        x,
        y,
        width,
        height,
    };
    let cropped = shot.crop(region).map_err(|e| format!("{e:?}"))?;
    let dir = pictures_dir().join("VAYNEX");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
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
    let path = dir.join(format!(
        "{safe}_{}.png",
        chrono::Local::now().format("%Y-%m-%d_%H-%M-%S")
    ));
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(file),
        cropped.size.width,
        cropped.size.height,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    // the window is opaque: every pixel fully drawn
    let mut rgba = cropped.rgba.to_vec();
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    Ok(path)
}

pub(crate) fn write_qa_snapshot(
    shot: &iced::window::Screenshot,
    path: &std::path::Path,
) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut encoder = png::Encoder::new(
        std::io::BufWriter::new(file),
        shot.size.width,
        shot.size.height,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer
        .write_image_data(&shot.rgba)
        .map_err(|e| e.to_string())
}

fn pictures_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map_or_else(
        || PathBuf::from("."),
        |home| PathBuf::from(home).join("Pictures"),
    )
}
