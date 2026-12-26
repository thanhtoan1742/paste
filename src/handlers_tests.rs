use super::*;
use crate::config::Config;
use crate::state::new_app_state;
use tower::ServiceExt;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nnot really pixels";
const FORM: &str = "application/x-www-form-urlencoded";
const MULTIPART: &str = "multipart/form-data; boundary=B";

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Reply {
    fn text(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.body)
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).map_or("", |v| v.to_str().unwrap())
    }
    fn id(&self) -> String {
        assert_eq!(self.status, StatusCode::SEE_OTHER, "{}", self.text());
        self.header("location").rsplit('/').next().unwrap().to_string()
    }
}

struct Site {
    state: Arc<AppState>,
    app: Router,
    cookie: String,
}

impl Site {
    fn new(change: impl FnOnce(&mut Config)) -> Self {
        let mut config = Config {
            max_size: 1000,
            max_image_size: 2000,
            max_pastes: 8,
            max_total_bytes: 100_000,
            user: "me".into(),
            password: "pw".into(),
            ..Config::default()
        };
        change(&mut config);
        let state = new_app_state(config);
        let cookie = format!("other=1; paste_session={}", state.sessions.create());
        Self { app: build_app(state.clone()), state, cookie }
    }

    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: impl Into<Body>) -> Reply {
        let mut req = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let res = self.app.clone().oneshot(req.body(body.into()).unwrap()).await.unwrap();
        let (parts, body) = res.into_parts();
        let body = axum::body::to_bytes(body, 1 << 26).await.unwrap().to_vec();
        Reply { status: parts.status, headers: parts.headers, body }
    }

    async fn get(&self, uri: &str) -> Reply {
        self.send("GET", uri, &[], Body::empty()).await
    }
    async fn get_in(&self, uri: &str) -> Reply {
        self.send("GET", uri, &[("cookie", &self.cookie)], Body::empty()).await
    }
    async fn form(&self, uri: &str, body: &str) -> Reply {
        self.send("POST", uri, &[("content-type", FORM)], body.to_string()).await
    }
    async fn form_in(&self, uri: &str, body: &str) -> Reply {
        self.send("POST", uri, &[("content-type", FORM), ("cookie", &self.cookie)], body.to_string()).await
    }
    async fn upload(&self, fields: &[(&str, &str)], image: Option<(&str, &[u8])>) -> Reply {
        self.send("POST", "/", &[("content-type", MULTIPART)], multipart_body(fields, image)).await
    }
}

fn site() -> Site {
    Site::new(|_| {})
}

fn multipart_body(fields: &[(&str, &str)], image: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut b = Vec::new();
    for (name, value) in fields {
        b.extend(format!("--B\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes());
    }
    if let Some((filename, data)) = image {
        b.extend(format!("--B\r\nContent-Disposition: form-data; name=\"image\"; filename=\"{filename}\"\r\nContent-Type: image/png\r\n\r\n").bytes());
        b.extend(data);
        b.extend(b"\r\n");
    }
    b.extend(b"--B--\r\n");
    b
}

// ---- Access ----

#[tokio::test]
async fn dashboard_and_delete_need_login() {
    let s = site();
    let id = s.form("/", "content=x&visibility=public").await.id();
    for r in [
        s.get("/").await,
        s.send("GET", "/", &[("cookie", "paste_session=bad")], Body::empty()).await,
        s.form(&format!("/{id}/delete"), "").await,
    ] {
        assert_eq!((r.status, r.header("location")), (StatusCode::SEE_OTHER, "/login"));
    }
    assert_eq!(s.get(&format!("/{id}")).await.status, StatusCode::OK);
    let r = s.form_in(&format!("/{id}/delete"), "").await;
    assert_eq!((r.status, r.header("location")), (StatusCode::SEE_OTHER, "/"));
    assert_eq!(s.get(&format!("/{id}")).await.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn private_pastes_look_missing_until_login() {
    let s = site();
    let id = s.form_in("/", "content=hush&visibility=private").await.id();
    let missing = s.get("/AAAAAAAA").await;
    for uri in [format!("/{id}"), format!("/{id}/raw")] {
        let r = s.get(&uri).await;
        assert_eq!(r.status, StatusCode::NOT_FOUND);
        assert!(!r.text().contains("hush"));
        // Same page as an unknown ID, apart from the ID and the nonce
        let clean = |r: &Reply, id: &str| {
            let csp = r.header("content-security-policy").to_string();
            let nonce = csp.split("'nonce-").nth(1).unwrap().split('\'').next().unwrap().to_string();
            r.text().replace(&nonce, "N").replace(id, "ID")
        };
        assert_eq!(clean(&r, &id), clean(&missing, "AAAAAAAA"));
        assert!(r.text().contains(&format!("/login?paste={id}")));
    }
    assert!(s.get_in(&format!("/{id}")).await.text().contains("hush"));
    assert_eq!(s.get_in(&format!("/{id}/raw")).await.body, b"hush");
}

#[tokio::test]
async fn visibility_must_be_chosen() {
    let s = site();
    for body in ["content=keep+me", "content=keep+me&visibility=", "content=keep+me&visibility=maybe"] {
        let r = s.form_in("/", body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.text().contains("Choose public or private") && r.text().contains("keep me"));
    }
    let r = s.form("/", "content=keep+me&visibility=private").await;
    assert_eq!(r.status, StatusCode::UNAUTHORIZED);
    assert!(r.text().contains("keep me"));
    assert!(s.state.pastes.read().await.is_empty());
}

#[tokio::test]
async fn lockdown_makes_everything_private() {
    let s = Site::new(|c| c.lockdown = true);
    assert_eq!(s.form("/", "content=x&visibility=public").await.status, StatusCode::UNAUTHORIZED);
    let id = s.form_in("/", "content=x&visibility=public").await.id();
    assert_eq!(s.get(&format!("/{id}")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.get(&format!("/{id}/raw")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.get_in(&format!("/{id}")).await.status, StatusCode::OK);
    assert_eq!(s.get("/login").await.status, StatusCode::OK);
}

#[tokio::test]
async fn posts_from_other_sites_are_refused() {
    let s = site();
    let id = s.form("/", "content=x&visibility=public").await.id();
    let uri = format!("/{id}/delete");
    for from in ["cross-site", "same-site"] {
        let r = s.send("POST", &uri, &[("cookie", &s.cookie), ("sec-fetch-site", from)], Body::empty()).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
    }
    let r = s.send("POST", &uri, &[("cookie", &s.cookie), ("sec-fetch-site", "same-origin")], Body::empty()).await;
    assert_eq!(r.status, StatusCode::SEE_OTHER);
}

// ---- Login ----

#[tokio::test]
async fn login_sets_a_session_cookie_that_logout_ends() {
    let s = Site::new(|c| c.prefix = "/paste".into());
    let r = s
        .send("POST", "/paste/login", &[("content-type", FORM), ("x-forwarded-proto", "https")], "user=me&password=pw")
        .await;
    assert_eq!((r.status, r.header("location")), (StatusCode::SEE_OTHER, "/paste"));
    let set = r.header("set-cookie");
    assert!(set.ends_with("; HttpOnly; SameSite=Lax; Path=/paste; Secure"), "{set}");
    let cookie = set.split(';').next().unwrap();

    let dash = |c: String| {
        let s = &s;
        async move { s.send("GET", "/paste", &[("cookie", &c)], Body::empty()).await.status }
    };
    assert_eq!(dash(cookie.into()).await, StatusCode::OK);
    // A leftover cookie from an older version comes first
    assert_eq!(dash(format!("paste_session=old; {cookie}")).await, StatusCode::OK);
    // Following a link can't log anyone out
    s.send("GET", "/paste/logout", &[("cookie", cookie)], Body::empty()).await;
    assert_eq!(dash(cookie.into()).await, StatusCode::OK);
    let r = s.send("POST", "/paste/logout", &[("cookie", cookie)], Body::empty()).await;
    assert!(r.header("set-cookie").contains("Max-Age=0"));
    assert_eq!(dash(cookie.into()).await, StatusCode::SEE_OTHER, "copied cookie still worked after logout");
}

#[tokio::test]
async fn secure_flag_follows_proxy_or_config() {
    let login = |s: Site, h: &'static [(&'static str, &'static str)]| async move {
        s.send("POST", "/login", h, "user=me&password=pw").await.header("set-cookie").contains("; Secure")
    };
    assert!(!login(site(), &[]).await);
    assert!(login(site(), &[("x-forwarded-proto", "https")]).await);
    assert!(login(Site::new(|c| c.cookie_secure = Some(true)), &[]).await);
    assert!(!login(Site::new(|c| c.cookie_secure = Some(false)), &[("x-forwarded-proto", "https")]).await);
}

#[tokio::test]
async fn logout_all_needs_login_and_ends_every_session() {
    let s = site();
    let other = s.state.sessions.create();
    s.form("/logout-all", "").await;
    assert!(s.state.sessions.check(&other));
    s.form_in("/logout-all", "").await;
    assert!(!s.state.sessions.check(&other));
    assert_eq!(s.get_in("/").await.status, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn login_failures_and_return_address() {
    let s = site();
    for body in ["user=me&password=no", "user=no&password=pw", "user=me", "", "%%%"] {
        let r = s.form("/login", body).await;
        assert_eq!(r.status, StatusCode::UNAUTHORIZED);
        assert_eq!(r.header("set-cookie"), "");
        assert!(r.text().contains("Wrong username or password"));
    }
    assert!(s.form("/login", "user=me&password=no&paste=Ab12").await.text().contains("name=\"paste\" value=\"Ab12\""));
    let to = |r: Reply| r.header("location").to_string();
    assert_eq!(to(s.form("/login", "user=me&password=pw&paste=Ab12").await), "/Ab12");
    for bad in ["%2F%2Fevil.example", "https:%2F%2Fevil", "..%2Fx", "%0d%0aX:1"] {
        assert_eq!(to(s.form("/login", &format!("user=me&password=pw&paste={bad}")).await), "/");
    }
    assert!(s.get("/login?paste=Ab12").await.text().contains("value=\"Ab12\""));
    assert_eq!(s.form("/login", &"x".repeat(5000)).await.status, StatusCode::PAYLOAD_TOO_LARGE);
}

// ---- Creating ----

#[tokio::test]
async fn text_round_trips() {
    let s = site();
    let r = s.form("/", "content=h%C3%A9llo+%E6%97%A5%0D%0A%F0%9F%8E%89&visibility=public&ttl=30").await;
    let id = r.id();
    assert_eq!(id.len(), 8);
    let page = s.get(&format!("/{id}")).await;
    assert!(page.text().contains("héllo 日") && page.text().contains("30 min"));
    assert!(!page.text().contains("/delete"), "delete offered to an anonymous visitor");
    assert!(s.get_in(&format!("/{id}")).await.text().contains("/delete"));
    let raw = s.get(&format!("/{id}/raw")).await;
    assert_eq!(raw.text(), "héllo 日\n🎉");
    assert_eq!(raw.header("content-type"), "text/plain; charset=utf-8");
    let id = s.upload(&[("content", "from multipart"), ("visibility", "public")], None).await.id();
    assert!(s.get(&format!("/{id}")).await.text().contains("from multipart"));
}

#[tokio::test]
async fn images_are_served_from_their_own_address() {
    let s = site();
    let id = s.upload(&[("visibility", "public")], Some(("cat.png", PNG))).await.id();
    let page = s.get(&format!("/{id}")).await;
    assert!(page.text().contains(&format!("<img src=\"/{id}/raw\" alt=\"cat.png\">")));
    let raw = s.get(&format!("/{id}/raw")).await;
    assert_eq!((raw.header("content-type"), &raw.body[..]), ("image/png", PNG));
    assert!(raw.header("content-security-policy").contains("sandbox"));
    assert_eq!(raw.header("x-content-type-options"), "nosniff");
}

#[tokio::test]
async fn image_filename_cannot_inject_markup() {
    let s = site();
    for name in ["x\\\" onerror=\\\"alert(1)", "\\\"><script>alert(1)</script>", "' onload='alert(1)"] {
        let id = s.upload(&[("visibility", "public")], Some((name, PNG))).await.id();
        for page in [s.get(&format!("/{id}")).await, s.get_in("/").await] {
            let html = page.text();
            assert!(!html.contains("\" onerror=") && !html.contains("' onload=") && !html.contains("<script>alert"));
            let csp = page.header("content-security-policy");
            assert!(csp.contains("script-src 'nonce-") && !csp.contains("unsafe-inline"));
        }
    }
}

#[tokio::test]
async fn only_real_images_are_accepted() {
    let s = site();
    for data in [&b"<svg xmlns='http://www.w3.org/2000/svg' onload='alert(1)'/>"[..], b"<html>", b"x"] {
        let r = s.upload(&[("visibility", "public")], Some(("a.png", data))).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.text().contains("Choose a PNG, JPEG, GIF or WebP"));
    }
}

#[tokio::test]
async fn rejected_forms_explain_and_keep_the_text() {
    let s = site();
    for (body, message) in [
        ("content=keep+me&visibility=public&ttl_custom=1441", "from 1 to 1440 minutes"),
        ("content=keep+me&visibility=public&ttl_custom=0", "from 1 to 1440 minutes"),
        ("content=keep+me&visibility=public&ttl_custom=307445734561825861", "from 1 to 1440 minutes"),
        ("content=keep+me&visibility=public&ttl=abc", "from 1 to 1440 minutes"),
    ] {
        let r = s.form("/", body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.text().contains(message) && r.text().contains("\nkeep me</textarea>"), "{body}");
        assert!(r.text().contains("value=\"public\" required checked"));
    }
    let r = s.upload(&[("content", "keep me"), ("visibility", "public")], Some(("a.png", PNG))).await;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.text().contains("either text or an image") && r.text().contains("keep me"));
    for body in ["", "content=&visibility=public", "content=++&visibility=public", "{\"a\":1}"] {
        let r = s.form("/", body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.text().contains("Nothing to save yet"));
    }
    assert_eq!(s.form("/", "content=%FF&visibility=public").await.status, StatusCode::BAD_REQUEST);
    assert_eq!(s.state.budget.used(), 0);
}

#[tokio::test]
async fn too_large_is_explained_at_every_size() {
    let s = site();
    let big = |n| "x".repeat(n);
    let image = |n| [PNG, &vec![0; n][..]].concat();
    let max_body = s.state.config.max_body();
    let replies = [
        s.form("/", &format!("content={}&visibility=public", big(1001))).await,
        s.form("/", &format!("content={}&visibility=public", big(max_body * 3))).await,
        s.upload(&[("visibility", "public")], Some(("a.png", &image(2000)))).await,
        s.upload(&[("visibility", "public")], Some(("a.png", &image(max_body * 3)))).await,
    ];
    for r in replies {
        assert_eq!(r.status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(r.text().contains("The limit is 1000 B for text and 2 KB for images."), "{}", r.text());
    }
    assert_eq!(s.state.budget.used(), 0);
    // Exactly at the limit is fine
    let id = s.upload(&[("visibility", "public")], Some(("a.png", &image(2000 - PNG.len())))).await.id();
    assert_eq!(s.get(&format!("/{id}/raw")).await.body.len(), 2000);
}

#[tokio::test]
async fn scripts_get_plain_messages() {
    let s = site();
    let h = [("content-type", FORM), ("accept", "text/plain")];
    let r = s.send("POST", "/", &h, "content=x&visibility=public").await;
    assert_eq!(r.status, StatusCode::CREATED);
    assert_eq!(s.get(&r.text()).await.status, StatusCode::OK);
    let r = s.send("POST", "/", &h, "content=x").await;
    assert_eq!((r.status, &*r.text()), (StatusCode::BAD_REQUEST, "Choose public or private to continue."));
    assert!(r.header("content-type").starts_with("text/plain"));
}

#[tokio::test]
async fn malformed_uploads_get_an_answer() {
    let s = site();
    let head = "--B\r\nContent-Disposition: form-data; name=\"content\"\r\n\r\n";
    for (ct, body) in [
        (MULTIPART, head.to_string()),
        (MULTIPART, format!("{head}--B--")),
        (MULTIPART, "junk".into()),
        ("multipart/form-data", format!("{head}x\r\n--B--")),
    ] {
        let r = s.send("POST", "/", &[("content-type", ct)], body).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
        assert!(r.text().contains("class=\"alert\""));
    }
}

// ---- Limits ----

#[tokio::test]
async fn slots_are_kept_for_logged_in_use() {
    let s = site();
    for _ in 0..7 {
        s.form("/", "content=x&visibility=public").await.id();
    }
    let r = s.form("/", "content=keep+me&visibility=public").await;
    assert_eq!(r.status, StatusCode::INSUFFICIENT_STORAGE);
    assert!(r.text().contains("no room") && r.text().contains("keep me"));
    s.form_in("/", "content=x&visibility=public").await.id();
    assert_eq!(s.form_in("/", "content=x&visibility=public").await.status, StatusCode::INSUFFICIENT_STORAGE);
    // Expired pastes make room at once, without waiting for the sweeper
    for e in s.state.pastes.write().await.values_mut().take(3) {
        e.expires_at = Instant::now();
    }
    s.form("/", "content=x&visibility=public").await.id();
}

#[tokio::test]
async fn memory_is_bounded_and_returned() {
    let s = Site::new(|c| {
        c.max_image_size = 20_000;
        c.max_pastes = 1000;
    });
    let image = [PNG, &vec![0; 19_000][..]].concat();
    let up = || s.upload(&[("visibility", "public")], Some(("a.png", &image)));
    let mut ids = vec![];
    loop {
        let r = up().await;
        assert!(s.state.budget.used() <= 75_000);
        if r.status == StatusCode::INSUFFICIENT_STORAGE {
            break;
        }
        ids.push(r.id());
    }
    assert_eq!(ids.len(), 3);
    for id in ids {
        s.form_in(&format!("/{id}/delete"), "").await;
    }
    assert_eq!(s.state.budget.used(), 0);
    // A small image inside a large body must not keep the body alive
    s.upload(&[("junk", &"j".repeat(15_000)), ("visibility", "public")], Some(("a.png", PNG))).await.id();
    assert_eq!(s.state.budget.used(), PNG.len());
}

#[tokio::test]
async fn expired_pastes_are_gone_everywhere() {
    let s = site();
    let id = s.form("/", "content=old&visibility=public").await.id();
    s.state.pastes.write().await.get_mut(&id).unwrap().expires_at = Instant::now();
    assert_eq!(s.get(&format!("/{id}")).await.status, StatusCode::NOT_FOUND);
    assert_eq!(s.get(&format!("/{id}/raw")).await.status, StatusCode::NOT_FOUND);
    assert!(s.get_in("/").await.text().contains("No active pastes"));
}

// ---- Pages and routing ----

#[tokio::test]
async fn dashboard_lists_newest_first_and_hides_private_previews() {
    let s = site();
    let a = s.form("/", "content=first+one&visibility=public").await.id();
    let b = s.form_in("/", "content=secret+words&visibility=private").await.id();
    let c = s.upload(&[("visibility", "public")], Some(("cat.png", PNG))).await.id();
    let page = s.get_in("/").await;
    let html = page.text();
    let at = |x: &str| html.find(&format!("<code>{x}</code>")).unwrap();
    assert!(at(&c) < at(&b) && at(&b) < at(&a));
    assert!(html.contains("3 active pastes") && html.contains("first one") && html.contains("cat.png"));
    assert!(html.contains("Preview hidden") && !html.contains("secret words"));
    assert!(!html.contains("<img"));
}

#[tokio::test]
async fn every_page_has_viewport_language_and_safe_headers() {
    let s = site();
    let id = s.form("/", "content=x&visibility=public").await.id();
    for r in [s.get("/login").await, s.get_in("/").await, s.get(&format!("/{id}")).await, s.get("/nope").await, s.form("/", "").await] {
        let html = r.text();
        assert!(html.contains("name=\"viewport\"") && html.contains("<html lang=\"en\">"));
        assert!(html.ends_with("</html>"));
        assert_eq!(r.header("cache-control"), "no-store");
        assert_eq!(r.header("x-frame-options"), "DENY");
        assert_eq!(r.header("strict-transport-security"), "");
    }
}

#[tokio::test]
async fn prefix_applies_to_every_address() {
    let s = Site::new(|c| c.prefix = "/paste".into());
    let r = s.form("/paste", "content=x&visibility=public").await;
    assert!(r.header("location").starts_with("/paste/"));
    let id = r.id();
    let pages = [s.get_in("/paste").await, s.get(&format!("/paste/{id}")).await, s.get("/paste/login").await, s.get("/paste/none").await];
    for page in pages {
        for attr in ["href=\"", "action=\"", "src=\""] {
            for rest in page.text().split(attr).skip(1) {
                assert!(rest.starts_with("/paste"), "{attr}{}", &rest[..20]);
            }
        }
    }
    assert_eq!(s.get("/paste").await.header("location"), "/paste/login");
}

#[tokio::test]
async fn trailing_slashes_redirect_within_the_site() {
    let s = site();
    for (from, to) in [("/foo/", "/foo"), ("/foo//?a=1", "/foo?a=1"), ("//evil.example/", "/evil.example"), ("//", "/")] {
        let r = s.get(from).await;
        assert_eq!((r.status, r.header("location")), (StatusCode::PERMANENT_REDIRECT, to));
    }
    assert_eq!(s.get_in("/").await.status, StatusCode::OK);
}

#[test]
fn client_ip_accepts_only_addresses() {
    let ip = |v: &'static str| client_ip(&HeaderMap::from_iter([("cf-connecting-ip".parse().unwrap(), HeaderValue::from_static(v))]));
    assert_eq!(ip("2001:db8::1"), "2001:db8::1");
    assert_eq!(ip("1.2.3.4 forged=1"), "-");
    assert_eq!(client_ip(&HeaderMap::new()), "-");
}
