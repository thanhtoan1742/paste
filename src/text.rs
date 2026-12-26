use bytes::Bytes;
use http_body::{Body, Frame};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use crate::state::TextBlob;

/// Text is escaped in steps of about this many bytes and handed over in even
/// smaller pieces. The HTTP layer queues up to 16 pieces per connection, so
/// this keeps slow readers cheap however large the paste is.
const CHUNK: usize = 16 * 1024;
const PIECE: usize = 4 * 1024;
/// Line numbers and links cost far more HTML than the text itself, so they are
/// only added below these sizes.
const RICH_BYTES: usize = 512 * 1024;
const RICH_LINES: usize = 5000;
const RICH_LINE_BYTES: usize = 8 * 1024;

pub fn escape_into(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
}

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    escape_into(&mut out, s);
    out
}

fn is_rich(text: &str) -> bool {
    text.len() <= RICH_BYTES
        && text.split('\n').take(RICH_LINES + 1).count() <= RICH_LINES
        && text.split('\n').all(|l| l.len() <= RICH_LINE_BYTES)
}

/// A page with the paste's text in the middle, produced piece by piece as the
/// client reads it.
pub struct TextPage {
    head: Option<String>,
    blob: Arc<TextBlob>,
    pos: Option<usize>,
    line: usize,
    rich: bool,
    tail: Option<String>,
    pending: Bytes,
}

impl TextPage {
    pub fn new(head: String, blob: Arc<TextBlob>, tail: String) -> Self {
        let rich = is_rich(&blob.text);
        Self { head: Some(head), blob, pos: Some(0), line: 0, rich, tail: Some(tail), pending: Bytes::new() }
    }

    fn next_chunk(&mut self) -> Option<String> {
        if let Some(mut head) = self.head.take() {
            head.push_str(if self.rich { "<div class=\"text lines\">" } else { "<pre class=\"text\">\n" });
            return Some(head);
        }
        if self.pos.is_some() {
            return Some(if self.rich { self.rich_chunk() } else { self.plain_chunk() });
        }
        let tail = self.tail.take()?;
        Some(format!("{}{tail}", if self.rich { "</div>" } else { "</pre>" }))
    }

    fn rich_chunk(&mut self) -> String {
        let mut out = String::new();
        while let Some(start) = self.pos.filter(|_| out.len() < CHUNK) {
            let rest = &self.blob.text[start..];
            let (line, next) = match rest.find('\n') {
                Some(i) => (&rest[..i], Some(start + i + 1)),
                None => (rest, None),
            };
            self.pos = next;
            self.line += 1;
            let n = self.line;
            out.push_str(&format!(
                "<div class=\"line\"><button type=\"button\" class=\"ln\" tabindex=\"-1\" aria-label=\"Copy line {n}\">{n}</button><span class=\"lt\">"
            ));
            linkify_into(&mut out, line.strip_suffix('\r').unwrap_or(line));
            out.push_str("</span></div>");
        }
        out
    }

    fn plain_chunk(&mut self) -> String {
        let text = &self.blob.text;
        let start = self.pos.unwrap_or(text.len());
        let mut end = (start + CHUNK).min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.pos = Some(end).filter(|&e| e < text.len());
        escape(&text[start..end])
    }
}

impl Body for TextPage {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        while self.pending.is_empty() {
            match self.next_chunk() {
                Some(chunk) => self.pending = Bytes::from(chunk),
                None => return Poll::Ready(None),
            }
        }
        let n = self.pending.len().min(PIECE);
        Poll::Ready(Some(Ok(Frame::data(self.pending.split_to(n)))))
    }
}

fn linkify_into(out: &mut String, s: &str) {
    let mut rest = s;
    while let Some(at) = next_url(rest) {
        let (before, from) = rest.split_at(at);
        let end = from
            .find(|c: char| !c.is_ascii() || c.is_ascii_whitespace() || c.is_ascii_control() || matches!(c, '<' | '>' | '"' | '\''))
            .unwrap_or(from.len());
        let url = trim_url(&from[..end]);
        escape_into(out, before);
        out.push_str("<a href=\"");
        escape_into(out, url);
        out.push_str("\" target=\"_blank\" rel=\"noopener noreferrer\">");
        escape_into(out, url);
        out.push_str("</a>");
        rest = &from[url.len()..];
    }
    escape_into(out, rest);
}

fn next_url(s: &str) -> Option<usize> {
    match (s.find("http://"), s.find("https://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Leave sentence punctuation outside the link, and a closing bracket too
/// unless it was opened inside the address.
fn trim_url(mut url: &str) -> &str {
    while let Some(last) = url.chars().last() {
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => url.matches(')').count() > url.matches('(').count(),
            _ => false,
        };
        // Never cut into the scheme, so the caller always moves forward
        if !trim || url.ends_with("://") {
            break;
        }
        url = &url[..url.len() - 1];
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Budget, Reservation};

    fn page(text: &str) -> TextPage {
        let reservation = Reservation::new(&Arc::new(Budget::default()));
        TextPage::new("HEAD".into(), Arc::new(TextBlob { text: text.into(), reservation }), "TAIL".into())
    }

    fn render(text: &str) -> String {
        let mut p = page(text);
        let mut out = String::new();
        while let Some(c) = p.next_chunk() {
            assert!(c.len() < 150 * 1024, "chunk of {} bytes", c.len());
            out.push_str(&c);
        }
        out
    }

    fn link(s: &str) -> String {
        let mut out = String::new();
        linkify_into(&mut out, s);
        out
    }

    #[test]
    fn escapes_everything_that_matters() {
        assert_eq!(escape("a&<>\"'é🎉"), "a&amp;&lt;&gt;&quot;&#39;é🎉");
    }

    #[test]
    fn renders_lines_with_numbers() {
        let html = render("one\r\n\nthree");
        assert!(html.starts_with("HEAD<div") && html.ends_with("</div>TAIL"));
        assert_eq!(html.matches("class=\"line\"").count(), 3);
        assert!(html.contains(">3</button><span class=\"lt\">three</span>"));
        assert!(!html.contains('\r'));
    }

    #[test]
    fn large_or_odd_text_is_plain_and_complete() {
        let newlines = render(&"\n".repeat(1 << 20));
        assert!(newlines.len() < (1 << 20) + 200);
        let long = "é<".repeat(100_000);
        let html = render(&long);
        assert_eq!(html.matches("é&lt;").count(), 100_000);
        assert!(html.contains("<pre class=\"text\">\n"));
        assert!(!render(&format!("{} https://a.b", "x".repeat(9000))).contains("<a "));
    }

    #[test]
    fn links_keep_the_text_around_them() {
        let a = |u: &str| format!("<a href=\"{u}\" target=\"_blank\" rel=\"noopener noreferrer\">{u}</a>");
        assert_eq!(link("see https://a.com/x). Then"), format!("see {}). Then", a("https://a.com/x")));
        assert_eq!(link("http://a.com."), format!("{}.", a("http://a.com")));
        assert_eq!(link("https://w.org/a_(b)"), a("https://w.org/a_(b)"));
        assert_eq!(link("éhttps://x.comé"), format!("é{}é", a("https://x.com")));
        assert_eq!(link("https://a.b/?x=1&y=2"), a("https://a.b/?x=1&amp;y=2"));
        assert_eq!(link("https://a.b http://c.d").matches("<a ").count(), 2);
        assert_eq!(link("http://..."), format!("{}...", a("http://")));
    }

    #[test]
    fn hostile_text_stays_text() {
        for s in ["javascript:alert(1)", "<script>x</script>", "data:text/html,x"] {
            assert!(!link(s).contains("<a "), "{s}");
            assert!(!link(s).contains("<script"), "{s}");
        }
        let html = link("https://a.b/\"onclick=x 'https://a.b/'y");
        assert!(!html.contains("\"onclick"));
        assert!(html.contains("&quot;onclick=x"));
    }
}
