//! Zero-dependency standards-compliant 8-bit grayscale PNG encoder using
//! stored (uncompressed) DEFLATE blocks inside a zlib stream.

use std::fs;
use std::io;
use std::path::Path;

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const MAX_STORED_BLOCK: usize = 65_535;

/// Encode a tightly packed Gray8 buffer (`width * height` bytes) into a valid
/// 8-bit grayscale PNG byte stream.
pub fn encode_gray8_png(pixels: &[u8], width: u32, height: u32) -> Result<Vec<u8>, io::Error> {
    let w = width as usize;
    let h = height as usize;
    let expected = w
        .checked_mul(h)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PNG dimensions overflow"))?;
    if width == 0 || height == 0 || pixels.len() != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "PNG dimensions do not match pixel buffer length",
        ));
    }

    // Build filtered scanlines (filter type 0 = None per row).
    let raw_len = h
        .checked_mul(w + 1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PNG scanline overflow"))?;
    let mut raw = Vec::with_capacity(raw_len);
    for row in pixels.chunks_exact(w) {
        raw.push(0u8);
        raw.extend_from_slice(row);
    }

    let zlib = wrap_zlib_stored(&raw);

    let mut out = Vec::with_capacity(PNG_SIGNATURE.len() + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&PNG_SIGNATURE);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 0; // color type: grayscale
    ihdr[10] = 0; // compression: deflate
    ihdr[11] = 0; // filter: adaptive
    ihdr[12] = 0; // interlace: none
    write_chunk(&mut out, *b"IHDR", &ihdr);
    write_chunk(&mut out, *b"IDAT", &zlib);
    write_chunk(&mut out, *b"IEND", &[]);
    Ok(out)
}

pub fn write_gray8_png(path: impl AsRef<Path>, pixels: &[u8], width: u32, height: u32) -> io::Result<()> {
    let bytes = encode_gray8_png(pixels, width, height)?;
    if let Some(parent) = path.as_ref().parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

fn wrap_zlib_stored(raw: &[u8]) -> Vec<u8> {
    let block_count = raw.len().div_ceil(MAX_STORED_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + raw.len() + block_count * 5 + 4);
    // Zlib header: CMF=0x78 (32K window, deflate), FLG=0x01 (check bits: 0x7801 % 31 == 0)
    out.push(0x78);
    out.push(0x01);

    if raw.is_empty() {
        out.push(0x01); // BFINAL=1, BTYPE=00
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(!0u16).to_le_bytes());
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let len = (raw.len() - offset).min(MAX_STORED_BLOCK);
            let is_final = offset + len == raw.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            let len16 = len as u16;
            out.extend_from_slice(&len16.to_le_bytes());
            out.extend_from_slice(&(!len16).to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }

    let adler = adler32(raw);
    out.extend_from_slice(&adler.to_be_bytes());
    out
}

fn write_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(&chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD_ADLER;
        b = (b + a) % MOD_ADLER;
    }
    (b << 16) | a
}

fn crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
