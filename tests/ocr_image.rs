use dokohon::capture::build_bmp_bytes;
use dokohon::ocr::recognize_en;

#[test]
fn white_image_has_no_text() {
    let bmp = build_bmp_bytes(64, 32, &vec![255u8; 64 * 32 * 4]);

    let text = recognize_en(&bmp).expect("OCR should accept a blank image");
    assert!(text.trim().is_empty(), "expected no text, got {:?}", text);
}
