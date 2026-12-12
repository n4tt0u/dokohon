const FILE_HEADER_SIZE: usize = 14;
const INFO_HEADER_SIZE: usize = 40;
const BYTES_PER_PIXEL: usize = 4;

pub fn build_bmp_bytes(width: u32, height: u32, bgra_pixels: &[u8]) -> Vec<u8> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(BYTES_PER_PIXEL));
    match expected {
        Some(n) if n == bgra_pixels.len() => {}
        _ => return Vec::new(),
    }

    let pixel_offset = FILE_HEADER_SIZE + INFO_HEADER_SIZE;
    let file_size = pixel_offset + bgra_pixels.len();
    let mut out = Vec::with_capacity(file_size);

    // BITMAPFILEHEADER
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(pixel_offset as u32).to_le_bytes());

    // BITMAPINFOHEADER
    out.extend_from_slice(&(INFO_HEADER_SIZE as u32).to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    // A negative height means the rows are stored top-down, which lets us copy the caller's
    // top-down BGRA buffer as-is instead of flipping rows.
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(BYTES_PER_PIXEL as u16 * 8).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(bgra_pixels.len() as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());

    out.extend_from_slice(bgra_pixels);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_valid_header_for_tiny_bitmap() {
        let bmp = build_bmp_bytes(2, 1, &[0u8; 8]);
        assert_eq!(bmp.len(), 14 + 40 + 8);
        assert!(bmp.starts_with(b"BM"));
        let height = i32::from_le_bytes(bmp[22..26].try_into().unwrap());
        assert_eq!(height, -1);
    }

    #[test]
    fn header_fields_are_laid_out_per_spec() {
        let pixels: Vec<u8> = (0..48u8).collect();
        let bmp = build_bmp_bytes(2, 6, &pixels);
        assert_eq!(&bmp[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(bmp[2..6].try_into().unwrap()), 102);
        assert_eq!(u32::from_le_bytes(bmp[10..14].try_into().unwrap()), 54);
        assert_eq!(u32::from_le_bytes(bmp[14..18].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(bmp[18..22].try_into().unwrap()), 2);
        assert_eq!(i32::from_le_bytes(bmp[22..26].try_into().unwrap()), -6);
        assert_eq!(u16::from_le_bytes(bmp[26..28].try_into().unwrap()), 1);
        assert_eq!(u16::from_le_bytes(bmp[28..30].try_into().unwrap()), 32);
        assert_eq!(u32::from_le_bytes(bmp[30..34].try_into().unwrap()), 0);
        assert_eq!(bmp[54..].to_vec(), pixels);
    }

    #[test]
    fn size_mismatch_returns_empty_vec() {
        assert!(build_bmp_bytes(2, 2, &[0u8; 8]).is_empty());
        assert!(build_bmp_bytes(2, 1, &[0u8; 9]).is_empty());
        assert!(build_bmp_bytes(0, 0, &[]).len() == 14 + 40);
    }
}
