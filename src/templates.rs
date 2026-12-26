use std::time::Duration;

use crate::config::Config;
use crate::image;
use crate::state::{PasteContent, PasteEntry};
use crate::text::escape;

const STYLE: &str = include_str!("style.css");
const SCRIPT: &str = include_str!("app.js");

/// What the visitor filled in, to show again next to an error.
#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub ttl: Option<String>,
    pub ttl_custom: String,
    pub visibility: String,
}

pub fn home_path(prefix: &str) -> &str {
    if prefix.is_empty() { "/" } else { prefix }
}

fn head(nonce: &str, title: &str, page_class: &str, logged_in: bool) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>{title}</title><style nonce="{nonce}">{STYLE}</style><script nonce="{nonce}">document.documentElement.classList.add('js')</script></head>
<body{state}><div class="page{page_class}">
"#,
        title = escape(title),
        state = if logged_in { " data-logged-in" } else { "" },
    )
}

fn tail(nonce: &str) -> String {
    format!("<p id=\"status\" class=\"sr\" role=\"status\"></p></div><script nonce=\"{nonce}\">{SCRIPT}</script></body></html>")
}

fn header(config: &Config, right: &str) -> String {
    format!("<header><a href=\"{}\">paste</a>{right}</header>\n", home_path(&config.prefix))
}

fn login_link(config: &Config) -> String {
    format!("<a href=\"{}/login\">Log in</a>", config.prefix)
}

pub fn format_size(bytes: usize) -> String {
    let (value, unit) = match bytes {
        0..1024 => return format!("{bytes} B"),
        1024..1_048_576 => (bytes as f64 / 1024.0, "KB"),
        _ => (bytes as f64 / 1_048_576.0, "MB"),
    };
    format!("{} {unit}", format!("{value:.1}").trim_end_matches(".0"))
}

pub fn format_left(left: Duration) -> String {
    let mins = left.as_secs().div_ceil(60);
    let join = |a: u64, unit_a: &str, b: u64, unit_b: &str| match b {
        0 => format!("{a} {unit_a}"),
        _ => format!("{a} {unit_a} {b} {unit_b}"),
    };
    match mins {
        0..60 => format!("{mins} min"),
        60..1440 => join(mins / 60, "h", mins % 60, "min"),
        _ => join(mins / 1440, "d", mins % 1440 / 60, "h"),
    }
}

fn format_ttl(mins: u64) -> String {
    let (n, unit) = match mins {
        m if m % 1440 == 0 && m > 1440 => (m / 1440, "day"),
        m if m % 60 == 0 => (m / 60, "hour"),
        m => (m, "minute"),
    };
    format!("{n} {unit}{}", if n == 1 { "" } else { "s" })
}

fn ttl_options(config: &Config, chosen: Option<&str>) -> String {
    let mut mins = vec![5, 15, 30, 60, 360, 720, 1440, config.default_ttl_mins];
    mins.retain(|&m| m <= config.max_ttl_mins());
    mins.sort_unstable();
    mins.dedup();
    let selected = chosen
        .and_then(|c| c.parse().ok())
        .filter(|m| mins.contains(m))
        .unwrap_or(config.default_ttl_mins);
    mins.iter()
        .map(|&m| {
            let sel = if m == selected { " selected" } else { "" };
            format!("<option value=\"{m}\"{sel}>{}</option>", format_ttl(m))
        })
        .collect()
}

fn visibility_choice(config: &Config, draft: &Draft) -> String {
    if config.lockdown {
        return "<div class=\"who\"><p class=\"hint\">Only people who are logged in can open pastes here.</p></div>".into();
    }
    let option = |value: &str, label: &str, hint: &str| {
        let checked = if draft.visibility == value { " checked" } else { "" };
        format!("<label><input type=\"radio\" name=\"visibility\" value=\"{value}\" required{checked}><span><b>{label}</b><span class=\"hint\">{hint}</span></span></label>")
    };
    format!(
        "<fieldset class=\"who\"><legend>Who can open this?</legend><div class=\"opts\">{}{}</div></fieldset>",
        option("public", "Public", "Anyone with the link"),
        option("private", "Private", "Only when logged in"),
    )
}

pub fn home_page(config: &Config, nonce: &str, logged_in: bool, error: Option<&str>, draft: &Draft, list: &str) -> String {
    let prefix = &config.prefix;
    let right = if logged_in {
        format!("<form method=\"POST\" action=\"{prefix}/logout\"><button>Log out</button></form>")
    } else {
        login_link(config)
    };
    let error = error
        .map(|e| format!("<p id=\"alert\" class=\"alert\" role=\"alert\">{}</p>", escape(e)))
        .unwrap_or_default();
    format!(
        r#"{head}{header}<main><form id="new" method="POST" action="{home}" enctype="multipart/form-data" data-max-image="{max_image}" data-max-text="{max_text}" data-accept="{accept}" data-login="{prefix}/login">{error}
<label class="lbl" id="new-label" for="content">New paste</label>
<div class="box" id="box"><textarea id="content" name="content" placeholder="Type or paste text">
{text}</textarea>
<div class="attach"><label class="no-js" for="image">Or an image, up to {limit}</label><input type="file" id="image" name="image" accept="{accept}"><label class="file js-only" for="image">Add image</label><span class="hint js-only"><span class="desk">or drop or paste one here. </span>Up to {limit}</span></div></div>
<p class="hint" id="kept" hidden>The text you typed is kept, but not included. Remove the image to go back to it.</p>
{who}
<div class="actions"><label>Expires after<select id="ttl" name="ttl">{ttl}</select></label><label>Minutes<input class="num" id="ttl-custom" name="ttl_custom" type="number" min="1" max="{max_ttl}" inputmode="numeric" value="{ttl_custom}"></label><button class="btn main" id="submit">Create paste</button></div>
</form>
{list}</main>
{tail}"#,
        head = head(nonce, "paste", "", logged_in),
        header = header(config, &right),
        home = home_path(prefix),
        max_image = config.max_image_size,
        max_text = config.max_size,
        accept = image::ACCEPT,
        // The newline after <textarea> is dropped by the browser, so one the
        // visitor typed first survives
        text = escape(&draft.text),
        limit = format_size(config.max_image_size),
        who = visibility_choice(config, draft),
        ttl = ttl_options(config, draft.ttl.as_deref()),
        max_ttl = config.max_ttl_mins(),
        ttl_custom = escape(&draft.ttl_custom),
        tail = tail(nonce),
    )
}

fn delete_form(config: &Config, id: &str) -> String {
    let id = escape(id);
    format!(
        "<form method=\"POST\" action=\"{}/{id}/delete\" data-confirm=\"Delete this paste?\" data-detail=\"{id} will stop working for everyone. This can’t be undone.\" data-ok=\"Delete\"><button class=\"btn quiet\" aria-label=\"Delete paste {id}\">Delete</button></form>",
        config.prefix
    )
}

/// The dashboard's list. `entries` are live pastes, newest first.
pub fn paste_list(config: &Config, entries: &[(String, PasteEntry)]) -> String {
    let now = std::time::Instant::now();
    let rows: String = entries
        .iter()
        .map(|(id, e)| {
            let (kind, size, preview) = match &e.content {
                PasteContent::Text(blob) => {
                    let line = blob.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    ("Text", blob.text.len(), line.trim_start().chars().take(100).collect())
                }
                PasteContent::Image { data, filename, .. } => ("Image", data.len(), filename.clone()),
            };
            let (tag, preview) = if e.private {
                ("Private", "<span class=\"hint\">Preview hidden</span>".to_string())
            } else {
                ("Public", format!("<span>{}</span>", escape(&preview)))
            };
            format!(
                "<li><a href=\"{}/{id}\"><code>{id}</code><span class=\"tag\">{tag}</span>{preview}<span class=\"hint\">{kind}, {}, {} left</span></a>{}</li>\n",
                config.prefix,
                format_size(size),
                format_left(e.expires_at.saturating_duration_since(now)),
                delete_form(config, id),
                id = escape(id),
            )
        })
        .collect();
    let title = match entries.len() {
        0 => "No active pastes".to_string(),
        1 => "1 active paste".to_string(),
        n => format!("{n} active pastes"),
    };
    format!(
        "<section class=\"list\"><h2>{title}</h2><ul>\n{rows}</ul><div class=\"foot\"><form method=\"POST\" action=\"{}/logout-all\"><button class=\"btn quiet\">Log out all devices</button></form></div></section>\n",
        config.prefix
    )
}

/// The parts of a paste's page before and after its content.
pub fn paste_page(config: &Config, nonce: &str, logged_in: bool, id: &str, entry: &PasteEntry) -> (String, String) {
    let prefix = &config.prefix;
    let id_esc = escape(id);
    let raw = format!("{prefix}/{id_esc}/raw");
    let left = format_left(entry.expires_at.saturating_duration_since(std::time::Instant::now()));
    let (tag, who) = if entry.private {
        ("Private", "Opens only when logged in.")
    } else {
        ("Public", "Anyone with the link can open it.")
    };
    let (title, before, name, size, first, second, download) = match &entry.content {
        PasteContent::Text(blob) => (
            format!("{id} - paste"),
            String::new(),
            String::new(),
            blob.text.len(),
            ("text", "Copy text"),
            ("link", "Copy link"),
            format!("{id}.txt"),
        ),
        PasteContent::Image { data, filename, .. } => (
            format!("{filename} - paste"),
            format!(
                "<a class=\"full\" href=\"{raw}\" aria-label=\"Open {name} full size\"><img src=\"{raw}\" alt=\"{name}\"></a>",
                name = escape(filename)
            ),
            format!("<b>{}</b><br>", escape(filename)),
            data.len(),
            ("link", "Copy link"),
            ("image", "Copy image"),
            filename.clone(),
        ),
    };
    let right = if logged_in {
        format!("<a href=\"{}\">New paste</a>", home_path(prefix))
    } else {
        login_link(config)
    };
    let delete = if logged_in { delete_form(config, id) } else { String::new() };
    (
        format!("{}{}<main>{before}", head(nonce, &title, " view", logged_in), header(config, &right)),
        format!(
            r#"
<p class="meta">{name}<span class="tag">{tag}</span> <span class="hint">{who} {size}, expires in {left}</span></p>
<div class="tools"><button type="button" class="btn main js-only" data-copy="{c1}">{l1}</button><button type="button" class="btn js-only" data-copy="{c2}">{l2}</button><a class="btn" href="{raw}" download="{download}">Download</a>{delete}</div></main>
{tail}"#,
            size = format_size(size),
            c1 = first.0,
            l1 = first.1,
            c2 = second.0,
            l2 = second.1,
            download = escape(&download),
            tail = tail(nonce),
        ),
    )
}

/// Shown alike for unknown, expired and private pastes, so that it doesn't
/// reveal which one it is.
pub fn unavailable_page(config: &Config, nonce: &str, logged_in: bool, id: &str) -> String {
    let (right, body) = if logged_in {
        (
            format!("<a href=\"{}\">New paste</a>", home_path(&config.prefix)),
            "<p>It has expired or been deleted, or the link is mistyped.</p>".to_string(),
        )
    } else {
        (
            String::new(),
            format!(
                "<p>It may have expired, or it may be private. If it’s yours, log in to open it.</p><a class=\"btn main\" href=\"{}/login?paste={}\">Log in</a>",
                config.prefix,
                if is_id(id) { id } else { "" }
            ),
        )
    };
    format!(
        "{}{}<main class=\"gone\"><h1>This paste isn’t available</h1>{body}</main>{}",
        head(nonce, "Not available - paste", "", logged_in),
        header(config, &right),
        tail(nonce),
    )
}

/// Whether a string could be a paste ID, and so is safe in a URL.
pub fn is_id(s: &str) -> bool {
    (1..=32).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

pub fn message_page(config: &Config, nonce: &str, title: &str, message: &str) -> String {
    format!(
        "{}{}<main class=\"gone\"><h1>{}</h1><p>{}</p><a class=\"btn main\" href=\"{}\">Go to paste</a></main>{}",
        head(nonce, "paste", "", false),
        header(config, ""),
        escape(title),
        escape(message),
        home_path(&config.prefix),
        tail(nonce),
    )
}

pub fn login_page(config: &Config, nonce: &str, error: Option<&str>, user: &str, paste: &str) -> String {
    let error = error
        .map(|e| format!("<p id=\"alert\" class=\"alert\" role=\"alert\">{}</p>", escape(e)))
        .unwrap_or_default();
    let (focus_user, focus_password) = if user.is_empty() { (" autofocus", "") } else { ("", " autofocus") };
    format!(
        r#"{head}{header}<main class="login">{error}<form method="POST" action="{prefix}/login">
<input type="hidden" name="paste" value="{paste}">
<label>Username<input name="user" value="{user}" autocomplete="username" autocapitalize="none" autocorrect="off" spellcheck="false" required{focus_user}></label>
<label>Password<input name="password" type="password" autocomplete="current-password" required{focus_password}></label>
<button class="btn main">Log in</button></form></main>
{tail}"#,
        head = head(nonce, "Log in - paste", "", false),
        header = header(config, ""),
        prefix = config.prefix,
        user = escape(user),
        paste = if is_id(paste) { paste } else { "" },
        tail = tail(nonce),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_times() {
        for (n, want) in [(0, "0 B"), (1023, "1023 B"), (1536, "1.5 KB"), (1_048_576, "1 MB"), (20_971_520, "20 MB")] {
            assert_eq!(format_size(n), want);
        }
        for (secs, want) in [(1, "1 min"), (900, "15 min"), (3600, "1 h"), (18_720, "5 h 12 min"), (90_000, "1 d 1 h")] {
            assert_eq!(format_left(Duration::from_secs(secs)), want);
        }
    }

    #[test]
    fn ttl_options_follow_the_config() {
        let config = Config { max_ttl_secs: 3600, default_ttl_mins: 45, ..Config::default() };
        let html = ttl_options(&config, None);
        assert!(html.contains("<option value=\"45\" selected>45 minutes</option>"));
        assert!(html.contains("<option value=\"60\">1 hour</option>"));
        assert!(!html.contains("360"));
        assert!(ttl_options(&config, Some("5")).contains("value=\"5\" selected"));
        assert!(ttl_options(&config, Some("\"><b>")).contains("value=\"45\" selected"));
    }

    #[test]
    fn home_shows_configured_limits_and_no_default_visibility() {
        let config = Config { max_image_size: 1_048_576, ..Config::default() };
        let html = home_page(&config, "N", true, None, &Draft::default(), "");
        assert!(html.contains("Up to 1 MB") && html.contains("data-max-image=\"1048576\""));
        assert!(html.contains("name=\"visibility\" value=\"public\" required>"));
        assert!(html.contains("name=\"visibility\" value=\"private\" required>"));
        assert!(!html.contains(" checked"));
    }

    #[test]
    fn home_restores_the_draft_escaped() {
        let draft = Draft {
            text: "</textarea><script>x</script>".into(),
            ttl: Some("30".into()),
            ttl_custom: "\"><i>".into(),
            visibility: "private".into(),
        };
        let html = home_page(&Config::default(), "N", false, Some("<b>no</b>"), &draft, "");
        assert!(html.contains("&lt;/textarea&gt;&lt;script&gt;x"));
        assert!(html.contains("value=\"&quot;&gt;&lt;i&gt;\""));
        assert!(html.contains("&lt;b&gt;no"));
        assert!(html.contains("value=\"private\" required checked>"));
        assert!(html.contains("value=\"30\" selected"));
    }

    #[test]
    fn lockdown_hides_the_choice() {
        let config = Config { lockdown: true, ..Config::default() };
        assert!(!home_page(&config, "N", true, None, &Draft::default(), "").contains("name=\"visibility\""));
    }

    #[test]
    fn scripts_and_styles_carry_the_nonce_and_nothing_is_inline() {
        let html = home_page(&Config::default(), "N0", true, None, &Draft::default(), "");
        assert_eq!(html.matches("<script").count(), html.matches("<script nonce=\"N0\"").count());
        assert_eq!(html.matches("<style").count(), 1);
        for bad in [" onclick=", " onload=", " onerror=", " style=\""] {
            assert!(!html.contains(bad), "{bad}");
        }
        assert!(!SCRIPT.contains("</script") && !SCRIPT.contains("innerHTML"));
        assert!(!STYLE.contains("</style"));
    }

    #[test]
    fn login_page_only_accepts_plain_ids() {
        let html = login_page(&Config::default(), "N", None, "\"x", "//evil.example");
        assert!(html.contains("name=\"paste\" value=\"\""));
        assert!(html.contains("value=\"&quot;x\""));
        assert!(login_page(&Config::default(), "N", None, "", "Ab_-9").contains("value=\"Ab_-9\""));
    }
}
