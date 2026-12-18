use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::BitmapDecoder;
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

/// One OCR word with its bounding rectangle in bitmap pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrWord {
    pub text: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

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
    /// The line's words with their own rectangles, in reading order.
    /// Icon-adjacent cleanup (`appearance::drop_icon_words`) needs
    /// them: a line rectangle alone cannot show that one of its
    /// "words" is a logo or a button glyph. Empty for lines built
    /// synthetically (unit tests); consumers must treat that as
    /// "no word-level evidence", never as "no words".
    pub words: Vec<OcrWord>,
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
        let mut items: Vec<OcrWord> = Vec::new();
        for j in 0..words.Size().map_err(|e| e.to_string())? {
            let word = words.GetAt(j).map_err(|e| e.to_string())?;
            let text = word.Text().map_err(|e| e.to_string())?.to_string();
            if text.trim().is_empty() {
                continue;
            }
            // BoundingRect is a Foundation::Rect of f32; round the edges
            // to whole bitmap pixels.
            let rect = word.BoundingRect().map_err(|e| e.to_string())?;
            let x = rect.X.round() as i32;
            let y = rect.Y.round() as i32;
            let right = (rect.X + rect.Width).round() as i32;
            let bottom = (rect.Y + rect.Height).round() as i32;
            items.push(OcrWord {
                text,
                x,
                y,
                w: right - x,
                h: bottom - y,
            });
        }
        if items.is_empty() {
            continue;
        }
        let left = items.iter().map(|w| w.x).min().unwrap_or(0);
        let top = items.iter().map(|w| w.y).min().unwrap_or(0);
        let right = items.iter().map(|w| w.x + w.w).max().unwrap_or(0);
        let bottom = items.iter().map(|w| w.y + w.h).max().unwrap_or(0);
        out.push(OcrLine {
            text: items
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
            words: items,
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
