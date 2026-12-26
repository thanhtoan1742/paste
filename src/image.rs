/// What the browser may send, for the file picker and the client-side check.
pub const ACCEPT: &str = "image/png,image/jpeg,image/gif,image/webp";

/// The type is read from the data, never from what the client claims. SVG is
/// left out on purpose: opened directly, it can run scripts on this origin.
pub fn detect(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// A name that is safe to show and to offer as a download name.
pub fn clean_filename(raw: Option<&str>, mime: &str) -> String {
    let base = raw.unwrap_or("").rsplit(['/', '\\']).next().unwrap_or("");
    let is_format = |c: char| matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name: String = base.chars().filter(|&c| !c.is_control() && !is_format(c)).take(120).collect();
    let name = name.trim().trim_start_matches('.');
    if name.is_empty() {
        format!("image.{}", mime.trim_start_matches("image/").replace("jpeg", "jpg"))
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_by_content() {
        assert_eq!(detect(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(detect(b"\xff\xd8\xff\xe0"), Some("image/jpeg"));
        assert_eq!(detect(b"GIF89a"), Some("image/gif"));
        assert_eq!(detect(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        for bad in [&b""[..], b"<svg onload=alert(1)>", b"<html>", b"RIFF\0\0\0\0WAVE", b"\x89PNG"] {
            assert_eq!(detect(bad), None);
        }
    }

    #[test]
    fn cleans_filenames() {
        assert_eq!(clean_filename(Some("C:\\x\\..\\a b.png"), "image/png"), "a b.png");
        assert_eq!(clean_filename(Some("../../etc/passwd"), "image/png"), "passwd");
        assert_eq!(clean_filename(Some("a\u{202e}gnp.exe\n"), "image/png"), "agnp.exe");
        assert_eq!(clean_filename(Some(""), "image/jpeg"), "image.jpg");
        assert_eq!(clean_filename(None, "image/png"), "image.png");
    }
}
