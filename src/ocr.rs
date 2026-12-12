use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::BitmapDecoder;
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

/// One OCR text line with its bounding rectangle in bitmap pixels.
/// The rectangle is the union of the line's word rectangles (WinRT OCR
/// only reports rectangles per word, never per line).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrLine {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

fn recognize(bmp_bytes: &[u8]) -> Result<OcrResult, String> {
    if bmp_bytes.is_empty() {
        return Err("empty image".into());
    }
    let stream = InMemoryRandomAccessStream::new().map_err(|e| e.to_string())?;
    let writer = DataWriter::CreateDataWriter(&stream).map_err(|e| e.to_string())?;
    writer.WriteBytes(bmp_bytes).map_err(|e| e.to_string())?;
    writer
        .StoreAsync()
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())?;
    let _ = writer.DetachStream();
    stream.Seek(0).map_err(|e| e.to_string())?;
    let decoder = BitmapDecoder::CreateAsync(&stream)
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())?;
    let bitmap = decoder
        .GetSoftwareBitmapAsync()
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())?;
    let lang_tag = HSTRING::from("en-US");
    let lang = Language::CreateLanguage(&lang_tag).map_err(|e| e.to_string())?;
    let engine = OcrEngine::TryCreateFromLanguage(&lang).map_err(|e| e.to_string())?;
    engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| e.to_string())?
        .get()
        .map_err(|e| e.to_string())
}

pub fn recognize_en(bmp_bytes: &[u8]) -> Result<String, String> {
    let result = recognize(bmp_bytes)?;
    result
        .Text()
        .map(|s| s.to_string())
        .map_err(|e| e.to_string())
}

/// Recognize and return the lines with their rectangles, in the order the
/// OCR engine reports them (sorting is the grouping step's job).
/// A blank image yields an empty Vec, not an error.
pub fn recognize_lines_en(bmp_bytes: &[u8]) -> Result<Vec<OcrLine>, String> {
    let result = recognize(bmp_bytes)?;
    let lines = result.Lines().map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for i in 0..lines.Size().map_err(|e| e.to_string())? {
        let line = lines.GetAt(i).map_err(|e| e.to_string())?;
        let words = line.Words().map_err(|e| e.to_string())?;
        let mut texts: Vec<String> = Vec::new();
        let (mut left, mut top, mut right, mut bottom) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for j in 0..words.Size().map_err(|e| e.to_string())? {
            let word = words.GetAt(j).map_err(|e| e.to_string())?;
            let text = word.Text().map_err(|e| e.to_string())?.to_string();
            if text.trim().is_empty() {
                continue;
            }
            // BoundingRect is a Foundation::Rect of f32; round the edges
            // to whole bitmap pixels.
            let rect = word.BoundingRect().map_err(|e| e.to_string())?;
            texts.push(text);
            left = left.min(rect.X.round() as i32);
            top = top.min(rect.Y.round() as i32);
            right = right.max((rect.X + rect.Width).round() as i32);
            bottom = bottom.max((rect.Y + rect.Height).round() as i32);
        }
        if texts.is_empty() {
            continue;
        }
        out.push(OcrLine {
            text: texts.join(" "),
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_is_err() {
        assert_eq!(recognize_en(&[]), Err("empty image".to_string()));
    }

    #[test]
    fn non_bmp_input_is_err() {
        assert!(recognize_en(b"not a bmp").is_err());
    }

    #[test]
    fn blank_image_yields_no_lines() {
        let bmp = crate::capture::build_bmp_bytes(64, 32, &vec![255u8; 64 * 32 * 4]);
        let lines = recognize_lines_en(&bmp).expect("OCR should accept a blank image");
        assert!(lines.is_empty(), "expected no lines, got {lines:?}");
    }
}
