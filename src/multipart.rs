use std::ops::Range;

/// RFC 2046 allows boundaries of up to 70 characters. Longer ones would make
/// the search below expensive.
const MAX_BOUNDARY: usize = 70;
const MAX_FIELDS: usize = 16;
const MAX_HEADERS: usize = 8 * 1024;

#[derive(Debug, PartialEq)]
pub struct Field {
    pub name: String,
    pub filename: Option<String>,
    /// Where the field's data sits in the body.
    pub data: Range<usize>,
}

/// The boundary from a Content-Type header, or None if this isn't multipart
/// form data with a usable boundary.
pub fn boundary(content_type: &str) -> Option<String> {
    let (_, params) = content_type.split_once(';')?;
    header_params(params)
        .into_iter()
        .find(|(k, _)| k == "boundary")
        .map(|(_, v)| v)
        .filter(|b| !b.is_empty() && b.len() <= MAX_BOUNDARY)
}

pub fn is_multipart(content_type: &str) -> bool {
    content_type
        .split(';')
        .next()
        .is_some_and(|t| t.trim().eq_ignore_ascii_case("multipart/form-data"))
}

pub fn parse(body: &[u8], boundary: &str) -> Result<Vec<Field>, &'static str> {
    let delimiter = format!("\r\n--{boundary}").into_bytes();
    let first = &delimiter[2..];

    let mut pos = if body.starts_with(first) {
        first.len()
    } else {
        find(body, &delimiter, 0).ok_or("no boundary")? + delimiter.len()
    };

    let mut fields = Vec::new();
    loop {
        // `pos` is just after a boundary
        if body[pos..].starts_with(b"--") {
            return Ok(fields);
        }
        if fields.len() == MAX_FIELDS {
            return Err("too many fields");
        }
        while matches!(body.get(pos), Some(b' ' | b'\t')) {
            pos += 1;
        }
        if !body[pos..].starts_with(b"\r\n") {
            return Err("malformed boundary");
        }
        pos += 2;

        let mut name = String::new();
        let mut filename = None;
        let headers_start = pos;
        loop {
            let window = &body[pos..body.len().min(headers_start + MAX_HEADERS)];
            let len = window
                .windows(2)
                .position(|w| w == b"\r\n")
                .ok_or("malformed headers")?;
            let line = String::from_utf8_lossy(&window[..len]).into_owned();
            pos += len + 2;
            if line.is_empty() {
                break;
            }
            let Some((key, value)) = line.split_once(':') else { continue };
            if !key.trim().eq_ignore_ascii_case("content-disposition") {
                continue;
            }
            let Some((_, params)) = value.split_once(';') else { continue };
            for (k, v) in header_params(params) {
                match k.as_str() {
                    "name" => name = v,
                    "filename" => filename = Some(v),
                    _ => {}
                }
            }
        }

        // The blank line's own CRLF may start the next boundary when a part
        // is empty, so look from there without letting the range go negative.
        let end = find(body, &delimiter, pos - 2).ok_or("truncated body")?;
        fields.push(Field { name, filename, data: pos..end.max(pos) });
        pos = end + delimiter.len();
    }
}

fn find(body: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    body[from..].windows(needle.len()).position(|w| w == needle).map(|i| i + from)
}

/// `a=b; c="d;\"e"` with lowercased keys.
fn header_params(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    loop {
        let mut key = String::new();
        while let Some(c) = chars.next_if(|&c| c != '=' && c != ';') {
            key.push(c);
        }
        let mut value = String::new();
        if chars.next_if_eq(&'=').is_some() {
            while chars.next_if(|c| c.is_whitespace()).is_some() {}
            if chars.next_if_eq(&'"').is_some() {
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' if matches!(chars.peek(), Some('"' | '\\')) => value.extend(chars.next()),
                        _ => value.push(c),
                    }
                }
                while chars.next_if(|&c| c != ';').is_some() {}
            } else {
                while let Some(c) = chars.next_if(|&c| c != ';') {
                    value.push(c);
                }
                value.truncate(value.trim_end().len());
            }
            out.push((key.trim().to_ascii_lowercase(), value));
        }
        if chars.next().is_none() {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text<'a>(body: &'a [u8], f: &Field) -> &'a [u8] {
        &body[f.data.clone()]
    }

    #[test]
    fn parses_text_and_file_fields() {
        let body = b"--B\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\nhello\r\nworld\r\n\
--B\r\nContent-Disposition: form-data; name=\"image\"; filename=\"t.png\"\r\nContent-Type: image/png\r\n\r\nda--Bta\r\n--B--\r\n";
        let f = parse(body, "B").unwrap();
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].name.as_str(), text(body, &f[0])), ("content", &b"hello\r\nworld"[..]));
        assert_eq!(f[0].filename, None);
        assert_eq!(f[1].filename.as_deref(), Some("t.png"));
        assert_eq!(text(body, &f[1]), b"da--Bta");
    }

    #[test]
    fn empty_form_and_empty_parts() {
        assert_eq!(parse(b"--B--\r\n", "B").unwrap(), vec![]);
        for body in [
            &b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n\r\n--B--"[..],
            // No line break of its own before the boundary: used to panic
            &b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n--B--"[..],
        ] {
            let f = parse(body, "B").unwrap();
            assert_eq!((f[0].name.as_str(), text(body, &f[0])), ("a", &b""[..]));
        }
    }

    #[test]
    fn filename_keeps_semicolons_and_quotes() {
        let body = b"--B\r\ncontent-disposition: form-data; name=\"image\"; filename=\"a;b \\\"c\\\"; name=x.png\"\r\n\r\nx\r\n--B--";
        let f = parse(body, "B").unwrap();
        assert_eq!(f[0].name, "image");
        assert_eq!(f[0].filename.as_deref(), Some("a;b \"c\"; name=x.png"));
    }

    #[test]
    fn non_utf8_filename_is_not_dropped() {
        let body = b"--B\r\nContent-Disposition: form-data; name=\"image\"; filename=\"caf\xe9.png\"\r\n\r\nx\r\n--B--";
        assert_eq!(parse(body, "B").unwrap()[0].filename.as_deref(), Some("caf\u{fffd}.png"));
    }

    #[test]
    fn every_truncation_is_an_error_and_never_panics() {
        let body = b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhi\r\n--B--";
        for n in 0..body.len() {
            assert!(parse(&body[..n], "B").is_err(), "accepted a body cut at {n}");
        }
        assert!(parse(body, "B").is_ok());
    }

    #[test]
    fn mutated_bodies_never_panic() {
        let body = b"--B\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\nhi\r\n--B\r\n\r\n\r\n--B--";
        for i in 0..body.len() {
            for b in [0, b'\r', b'\n', b'-', b'"', b';', b'=', 0xff] {
                let mut m = body.to_vec();
                m[i] = b;
                let _ = parse(&m, "B").map(|f| f.iter().map(|f| m[f.data.clone()].len()).sum::<usize>());
                m.remove(i);
                let _ = parse(&m, "B").map(|f| f.iter().map(|f| m[f.data.clone()].len()).sum::<usize>());
            }
        }
    }

    #[test]
    fn limits_fields_and_headers() {
        let many = b"--B\r\n\r\n".iter().chain(b"\r\n").copied().collect::<Vec<_>>().repeat(50);
        assert!(parse(&many, "B").is_err());
        let mut long = b"--B\r\nX: ".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_HEADERS * 2));
        long.extend(b"\r\n\r\nx\r\n--B--");
        assert!(parse(&long, "B").is_err());
    }

    #[test]
    fn boundary_variants() {
        for ok in [
            "multipart/form-data; boundary=B",
            "multipart/form-data; boundary=\"B\"",
            "multipart/form-data; charset=utf-8; Boundary=B",
            "Multipart/Form-Data; boundary=B; charset=utf-8",
        ] {
            assert!(is_multipart(ok));
            assert_eq!(boundary(ok).as_deref(), Some("B"), "{ok}");
        }
        assert_eq!(boundary("multipart/form-data; boundary=a=b").as_deref(), Some("a=b"));
        assert_eq!(boundary("multipart/form-data"), None);
        assert_eq!(boundary("multipart/form-data; boundary="), None);
        assert_eq!(boundary(&format!("multipart/form-data; boundary={}", "-".repeat(71))), None);
        assert!(!is_multipart("application/x-www-form-urlencoded"));
    }
}
