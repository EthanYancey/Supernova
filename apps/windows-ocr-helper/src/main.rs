#[cfg(target_os = "windows")]
use std::io::{self, Read, Write};

#[cfg(target_os = "windows")]
use serde::Serialize;

#[cfg(target_os = "windows")]
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Observation {
    text: String,
    confidence: f64,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[cfg(any(target_os = "windows", test))]
fn truncate_text(text: &str) -> String {
    text.chars().take(512).collect()
}

#[cfg(any(target_os = "windows", test))]
fn normalize_bbox(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    image_width: u32,
    image_height: u32,
) -> Option<[f64; 4]> {
    if image_width == 0
        || image_height == 0
        || [x, y, width, height].iter().any(|value| !value.is_finite())
        || width <= 0.0
        || height <= 0.0
    {
        return None;
    }
    let x_min = (x / image_width as f64).clamp(0.0, 1.0);
    let y_min = (y / image_height as f64).clamp(0.0, 1.0);
    let x_max = ((x + width) / image_width as f64).clamp(0.0, 1.0);
    let y_max = ((y + height) / image_height as f64).clamp(0.0, 1.0);
    (x_max > x_min && y_max > y_min).then_some([x_min, y_min, x_max, y_max])
}

#[cfg(target_os = "windows")]
fn recognize(
    engine: &windows::Media::Ocr::OcrEngine,
    rgba: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<Observation>, String> {
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Security::Cryptography::CryptographicBuffer;

    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return Err(format!(
            "RGBA byte length mismatch: expected {}, got {}",
            (width as usize) * (height as usize) * 4,
            rgba.len()
        ));
    }
    let mut bgra = Vec::with_capacity(rgba.len());
    for pixel in rgba.as_chunks::<4>().0 {
        bgra.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
    }
    let buffer =
        CryptographicBuffer::CreateFromByteArray(&bgra).map_err(|error| error.to_string())?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
    )
    .map_err(|error| error.to_string())?;
    let result = engine
        .RecognizeAsync(&bitmap)
        .map_err(|error| error.to_string())?
        .join()
        .map_err(|error| error.to_string())?;
    let lines = result.Lines().map_err(|error| error.to_string())?;
    let line_count = lines.Size().map_err(|error| error.to_string())?;
    let mut observations = Vec::new();
    for index in 0..line_count {
        if observations.len() == 128 {
            break;
        }
        let line = lines.GetAt(index).map_err(|error| error.to_string())?;
        let text = line.Text().map_err(|error| error.to_string())?.to_string();
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let words = line.Words().map_err(|error| error.to_string())?;
        let word_count = words.Size().map_err(|error| error.to_string())?;
        let mut union: Option<(f64, f64, f64, f64)> = None;
        for word_index in 0..word_count {
            let rect = words
                .GetAt(word_index)
                .map_err(|error| error.to_string())?
                .BoundingRect()
                .map_err(|error| error.to_string())?;
            let x = f64::from(rect.X);
            let y = f64::from(rect.Y);
            let right = x + f64::from(rect.Width);
            let bottom = y + f64::from(rect.Height);
            union = Some(match union {
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(right), y1.max(bottom)),
                None => (x, y, right, bottom),
            });
        }
        let Some((x0, y0, x1, y1)) = union else {
            continue;
        };
        let Some([x, y, x_max, y_max]) = normalize_bbox(x0, y0, x1 - x0, y1 - y0, width, height)
        else {
            continue;
        };
        observations.push(Observation {
            text: truncate_text(text),
            confidence: 0.5,
            x,
            y,
            width: x_max - x,
            height: y_max - y,
        });
    }
    Ok(observations)
}

#[cfg(target_os = "windows")]
fn read_exact<R: Read>(input: &mut R, length: usize) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = vec![0u8; length];
    let mut offset = 0;
    while offset < length {
        let read = input.read(&mut bytes[offset..])?;
        if read == 0 {
            return if offset == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated request",
                ))
            };
        }
        offset += read;
    }
    Ok(Some(bytes))
}

#[cfg(target_os = "windows")]
fn write_response(mut output: impl Write, response: &serde_json::Value) -> Result<(), String> {
    let payload = serde_json::to_vec(response).map_err(|error| error.to_string())?;
    if payload.len() > 1024 * 1024 {
        return Err("Windows OCR output exceeds 1 MiB limit".into());
    }
    output
        .write_all(&(payload.len() as u32).to_be_bytes())
        .and_then(|()| output.write_all(&payload))
        .and_then(|()| output.flush())
        .map_err(|error| error.to_string())
}

#[cfg(target_os = "windows")]
fn run_worker() -> Result<(), String> {
    use windows::Media::Ocr::OcrEngine;

    let engine =
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|error| error.to_string())?;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let Some(header) = read_exact(&mut input, 8).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        let width = u32::from_be_bytes(header[0..4].try_into().unwrap());
        let height = u32::from_be_bytes(header[4..8].try_into().unwrap());
        if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
            return Err("worker frame dimensions are invalid".into());
        }
        let length = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or_else(|| "worker frame size overflow".to_string())?;
        let rgba = read_exact(&mut input, length)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "worker RGBA frame is truncated".to_string())?;
        let response = match recognize(&engine, &rgba, width, height) {
            Ok(observations) => {
                serde_json::to_value(observations).map_err(|error| error.to_string())?
            }
            Err(error) => serde_json::json!({ "error": error }),
        };
        write_response(&mut output, &response)?;
    }
}

#[cfg(not(target_os = "windows"))]
fn run_worker() -> Result<(), String> {
    Err("Windows OCR helper is only available on Windows".into())
}

#[cfg(target_os = "windows")]
fn run_oneshot(arguments: &[String]) -> Result<(), String> {
    use windows::Media::Ocr::OcrEngine;

    let mut rgba_path: Option<&str> = None;
    let mut width: Option<u32> = None;
    let mut height: Option<u32> = None;
    let mut index = 0;
    while index < arguments.len() {
        let key = &arguments[index];
        let value = arguments
            .get(index + 1)
            .ok_or_else(|| format!("missing value for {key}"))?;
        match key.as_str() {
            "--rgba" => rgba_path = Some(value),
            "--width" => width = Some(value.parse().map_err(|_| "invalid width".to_string())?),
            "--height" => height = Some(value.parse().map_err(|_| "invalid height".to_string())?),
            _ => return Err(format!("unsupported argument: {key}")),
        }
        index += 2;
    }
    let path = rgba_path.ok_or_else(|| "missing --rgba".to_string())?;
    let width = width.ok_or_else(|| "missing --width".to_string())?;
    let height = height.ok_or_else(|| "missing --height".to_string())?;
    let rgba = if path == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        bytes
    } else {
        std::fs::read(path).map_err(|error| error.to_string())?
    };
    let engine =
        OcrEngine::TryCreateFromUserProfileLanguages().map_err(|error| error.to_string())?;
    let observations = recognize(&engine, &rgba, width, height)?;
    let response = serde_json::to_value(observations).map_err(|error| error.to_string())?;
    let payload = serde_json::to_vec(&response).map_err(|error| error.to_string())?;
    if payload.len() > 1024 * 1024 {
        return Err("Windows OCR output exceeds 1 MiB limit".into());
    }
    io::stdout()
        .write_all(&payload)
        .map_err(|error| error.to_string())?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn run_oneshot(_arguments: &[String]) -> Result<(), String> {
    Err("Windows OCR helper is only available on Windows".into())
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result = if arguments.len() == 1 && arguments[0] == "--worker" {
        run_worker()
    } else {
        run_oneshot(&arguments)
    };
    if let Err(error) = result {
        eprintln!("Windows OCR failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_word_union_and_rejects_invalid_geometry() {
        assert_eq!(
            normalize_bbox(100.0, 50.0, 200.0, 25.0, 1000, 500),
            Some([0.1, 0.1, 0.3, 0.15])
        );
        assert_eq!(
            normalize_bbox(-10.0, -10.0, 20.0, 20.0, 100, 100),
            Some([0.0, 0.0, 0.1, 0.1])
        );
        assert_eq!(normalize_bbox(0.0, 0.0, 0.0, 10.0, 100, 100), None);
        assert_eq!(normalize_bbox(f64::NAN, 0.0, 1.0, 1.0, 100, 100), None);
        assert_eq!(normalize_bbox(0.0, 0.0, 1.0, 1.0, 0, 100), None);
    }

    #[test]
    fn truncates_ocr_text_by_character_count() {
        let long = "界".repeat(600);
        let truncated = truncate_text(&long);
        assert_eq!(truncated.chars().count(), 512);
        assert_eq!(truncate_text("short"), "short");
    }
}
