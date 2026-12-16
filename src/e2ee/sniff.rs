//! Just enough file sniffing for encrypted attachments: the MIME type from the file name and
//! the pixel size of common image formats (the server cannot tell, it only sees ciphertext).

/// MIME type for a file name, by extension. Empty when unknown.
pub fn mime_for(name: &str) -> &'static str {
    let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "json" => "application/json",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "",
    }
}

/// Pixel size of a PNG, GIF, JPEG, BMP or WebP image, read from its header.
pub fn image_size(data: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u32::from(u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    let le16 = |at: usize| Some(u32::from(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?)));
    let be32 = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let le32 = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let size = if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        (be32(16)?, be32(20)?)
    } else if data.starts_with(b"GIF8") {
        (le16(6)?, le16(8)?)
    } else if data.starts_with(b"BM") {
        (le32(18)?, le32(22)?)
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        match data.get(12..16)? {
            b"VP8X" => {
                let w = le32(24)? & 0x00FF_FFFF;
                let h = (le32(27)?) & 0x00FF_FFFF;
                (w + 1, h + 1)
            }
            b"VP8 " => (le16(26)? & 0x3FFF, le16(28)? & 0x3FFF),
            b"VP8L" => {
                let bits = le32(21)?;
                ((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
            }
            _ => return None,
        }
    } else if data.starts_with(b"\xFF\xD8") {
        // Walk the JPEG segments to the first start-of-frame marker.
        let mut at = 2;
        loop {
            while *data.get(at)? != 0xFF {
                at += 1;
            }
            while *data.get(at)? == 0xFF {
                at += 1;
            }
            let marker = *data.get(at)?;
            at += 1;
            match marker {
                0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => break (be16(at + 5)?, be16(at + 3)?),
                0xD0..=0xD9 | 0x01 => {}
                _ => at += be16(at)? as usize,
            }
        }
    } else {
        return None;
    };
    (size.0 > 0 && size.1 > 0).then_some(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_types() {
        assert_eq!(mime_for("Photo.PNG"), "image/png");
        assert_eq!(mime_for("a.b.jpeg"), "image/jpeg");
        assert_eq!(mime_for("report.pdf"), "application/pdf");
        assert_eq!(mime_for("noextension"), "");
        assert_eq!(mime_for("x.unknown"), "");
    }

    #[test]
    fn image_sizes() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&640u32.to_be_bytes());
        png.extend_from_slice(&480u32.to_be_bytes());
        assert_eq!(image_size(&png), Some((640, 480)));

        let gif = b"GIF89a\x20\x00\x10\x00rest";
        assert_eq!(image_size(gif), Some((32, 16)));

        // JPEG: SOI, APP0 (length 4), SOF0 with height 0x0102 and width 0x0304.
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 1, 2, 0xFF, 0xC0, 0, 17, 8, 1, 2, 3, 4, 3];
        assert_eq!(image_size(&jpeg), Some((0x0304, 0x0102)));

        assert_eq!(image_size(b"not an image"), None);
        assert_eq!(image_size(b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(image_size(&[0xFF, 0xD8, 0xFF]), None);
        assert_eq!(image_size(&[]), None);
    }
}
