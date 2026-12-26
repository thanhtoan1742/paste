/// Key/value pairs of an `application/x-www-form-urlencoded` body.
pub fn pairs(body: &[u8]) -> impl Iterator<Item = (Vec<u8>, &[u8])> {
    body.split(|&b| b == b'&').filter_map(|pair| {
        let eq = pair.iter().position(|&b| b == b'=')?;
        Some((percent_decode(&pair[..eq]), &pair[eq + 1..]))
    })
}

pub fn percent_decode(s: &[u8]) -> Vec<u8> {
    let hex = |b: Option<&u8>| b.and_then(|&b| (b as char).to_digit(16));
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match (s[i], hex(s.get(i + 1)), hex(s.get(i + 2))) {
            (b'%', Some(hi), Some(lo)) => {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
            (b'+', ..) => out.push(b' '),
            (b, ..) => out.push(b),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_passes_malformed_input_through() {
        assert_eq!(percent_decode(b"h%C3%A9+%26"), "hé &".as_bytes());
        assert_eq!(percent_decode(b"a%+4b%zz%4"), b"a% 4b%zz%4");
        assert_eq!(percent_decode(b"%"), b"%");
        assert_eq!(percent_decode(b"%41"), b"A");
    }

    #[test]
    fn splits_pairs() {
        let got: Vec<_> = pairs(b"a=1&junk&b=x=y&=z").collect();
        assert_eq!(got, vec![(b"a".to_vec(), &b"1"[..]), (b"b".to_vec(), b"x=y"), (vec![], b"z")]);
    }
}
