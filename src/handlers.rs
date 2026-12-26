use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, HeaderValue, Request, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use bytes::Bytes;
use serde::Deserialize;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::form;
use crate::image;
use crate::multipart;
use crate::state::{AppState, Counted, PasteContent, PasteEntry, Reservation, TextBlob};
use crate::templates::{self, Draft};
use crate::text::TextPage;
use crate::upload::{self, ReadError};

pub const SWEEPER_INTERVAL_SECS: u64 = 60;

const COOKIE_NAME: &str = "paste_session";
const ID_LEN: usize = 8;
const MAX_LOGIN_BODY: usize = 4096;
/// Longest text to send back inside the form next to an error message.
const MAX_REDISPLAY: usize = 1024 * 1024;

type AppStateRef = State<Arc<AppState>>;

// ---- Sessions ----

fn session_tokens(headers: &HeaderMap) -> impl Iterator<Item = &str> {
    headers
        .get_all(header::COOKIE)
        .into_iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE_NAME)
        .map(|(_, v)| v)
}

fn logged_in(state: &AppState, headers: &HeaderMap) -> bool {
    session_tokens(headers).any(|t| state.sessions.check(t))
}

/// Set (or with an empty token, clear) the session cookie. It has no Max-Age,
/// so the browser drops it when closed, and it is limited to our own path so
/// other apps on the same host don't receive it.
fn set_session_cookie(state: &AppState, headers: &HeaderMap, response: &mut Response, token: &str) {
    let secure = state.config.cookie_secure.unwrap_or_else(|| {
        headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.split(',').next().is_some_and(|p| p.trim() == "https"))
    });
    let secure = if secure { "; Secure" } else { "" };
    let expire = if token.is_empty() { "; Max-Age=0" } else { "" };
    let path = templates::home_path(&state.config.prefix);
    let mut cookies = vec![format!("{COOKIE_NAME}={token}; HttpOnly; SameSite=Lax; Path={path}{secure}{expire}")];
    if path != "/" {
        // Earlier versions set the cookie for the whole host
        cookies.push(format!("{COOKIE_NAME}=; HttpOnly; SameSite=Lax; Path=/{secure}; Max-Age=0"));
    }
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(&cookie) {
            response.headers_mut().append(header::SET_COOKIE, value);
        }
    }
}

fn redirect_home(state: &AppState) -> Response {
    Redirect::to(templates::home_path(&state.config.prefix)).into_response()
}

fn redirect_login(state: &AppState) -> Response {
    Redirect::to(&format!("{}/login", state.config.prefix)).into_response()
}

/// The visitor's address as reported by Cloudflare, for logs only: anything
/// that reaches us without passing Cloudflare can put any address here.
fn client_ip(headers: &HeaderMap) -> String {
    headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<IpAddr>().ok())
        .map_or_else(|| "-".to_string(), |ip| ip.to_string())
}

// ---- Responses ----

fn nonce() -> String {
    nanoid::nanoid!(24)
}

/// Only scripts and styles carrying this response's nonce may run, so markup
/// injected into a page stays inert.
fn html(status: StatusCode, nonce: &str, body: impl Into<Body>) -> Response {
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; img-src 'self' blob:; \
         connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
    );
    let mut response = (status, Html(body.into())).into_response();
    if let Ok(value) = HeaderValue::from_str(&csp) {
        response.headers_mut().insert(header::CONTENT_SECURITY_POLICY, value);
    }
    response
}

async fn security_headers(req: Request<Body>, next: Next) -> Response {
    let mut response = next.run(req).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    // Pastes expire and get deleted, and logins end on borrowed devices, so
    // nothing here may be kept by the browser or a proxy
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers
        .entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; sandbox"));
    response
}

async fn request_logger(req: Request<Body>, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let ip = client_ip(req.headers());
    let started = Instant::now();
    let response = next.run(req).await;
    info!(
        method = %method,
        path = %path,
        ip = %ip,
        status = %response.status().as_u16(),
        duration_ms = started.elapsed().as_millis(),
        "request"
    );
    response
}

/// Refuse form posts that a browser says come from another site or subdomain.
async fn same_origin_posts(State(state): AppStateRef, req: Request<Body>, next: Next) -> Response {
    let foreign = req
        .headers()
        .get("sec-fetch-site")
        .is_some_and(|v| v == "cross-site" || v == "same-site");
    if req.method() == axum::http::Method::POST && foreign {
        upload::discard(req.into_body()).await;
        let nonce = nonce();
        let page = templates::message_page(&state.config, &nonce, "Request blocked", "This request came from another website.");
        return html(StatusCode::FORBIDDEN, &nonce, page);
    }
    next.run(req).await
}

async fn strip_trailing_slash(req: Request<Body>, next: Next) -> Response {
    let path = req.uri().path();
    if path != "/" && path.ends_with('/') {
        // Exactly one leading slash: "//host" would lead to another website
        let trimmed = path.trim_end_matches('/').trim_start_matches(['/', '\\']);
        let location = match req.uri().query() {
            Some(q) => format!("/{trimmed}?{q}"),
            None => format!("/{trimmed}"),
        };
        return Redirect::permanent(&location).into_response();
    }
    next.run(req).await
}

// ---- Creating ----

struct CreateError {
    status: StatusCode,
    message: String,
}

fn reject<T>(status: StatusCode, message: impl Into<String>) -> Result<T, CreateError> {
    Err(CreateError { status, message: message.into() })
}

/// A submitted form, before it has been checked.
#[derive(Default)]
struct Submission {
    text: Option<TextBlob>,
    image: Option<(Bytes, Option<String>)>,
    ttl: String,
    ttl_custom: String,
    visibility: String,
}

fn no_space<T>() -> Result<T, CreateError> {
    reject(
        StatusCode::INSUFFICIENT_STORAGE,
        "There is no room for another paste right now. Try again later, or delete some first.",
    )
}

fn too_large<T>(state: &AppState) -> Result<T, CreateError> {
    let (text, image) = (state.config.max_size, state.config.max_image_size);
    reject(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "This is too large. The limit is {} for text and {} for images.",
            templates::format_size(text),
            templates::format_size(image)
        ),
    )
}

fn text_blob(state: &AppState, bytes: Vec<u8>, reservation: Reservation) -> Result<TextBlob, CreateError> {
    let Ok(mut text) = String::from_utf8(bytes) else {
        return reject(StatusCode::BAD_REQUEST, "The text isn't valid UTF-8.");
    };
    // Browsers turn every line break in a form into CRLF
    if text.contains("\r\n") {
        text = text.replace("\r\n", "\n");
    }
    if text.len() > state.config.max_size {
        return too_large(state);
    }
    text.shrink_to_fit();
    let mut blob = TextBlob { text, reservation };
    blob.reservation.shrink_to(blob.text.len());
    Ok(blob)
}

fn short(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(64)]).trim().to_string()
}

fn parse_submission(state: &AppState, content_type: &str, body: Counted, limit: usize) -> Result<Submission, CreateError> {
    let mut sub = Submission::default();
    let reserve = |n: usize| {
        let mut r = Reservation::new(&state.budget);
        if r.grow(n, limit) { Ok(r) } else { no_space() }
    };

    if !multipart::is_multipart(content_type) {
        for (key, value) in form::pairs(&body.data) {
            match key.as_slice() {
                b"content" => {
                    let reservation = reserve(value.len())?;
                    sub.text = Some(text_blob(state, form::percent_decode(value), reservation)?);
                }
                b"ttl" => sub.ttl = short(&form::percent_decode(value)),
                b"ttl_custom" => sub.ttl_custom = short(&form::percent_decode(value)),
                b"visibility" => sub.visibility = short(&form::percent_decode(value)),
                _ => {}
            }
        }
        return Ok(sub);
    }

    let fields = multipart::boundary(content_type)
        .ok_or("no boundary")
        .and_then(|b| multipart::parse(&body.data, &b));
    let fields = match fields {
        Ok(f) => f,
        Err(reason) => {
            warn!(reason, "malformed upload");
            return reject(StatusCode::BAD_REQUEST, "The upload was incomplete. Try again.");
        }
    };
    let mut image = None;
    for field in fields {
        let data = &body.data[field.data.clone()];
        match field.name.as_str() {
            "content" => {
                if data.len() > state.config.max_size.saturating_mul(2) {
                    return too_large(state);
                }
                let reservation = reserve(data.len())?;
                sub.text = Some(text_blob(state, data.to_vec(), reservation)?);
            }
            "ttl" => sub.ttl = short(data),
            "ttl_custom" => sub.ttl_custom = short(data),
            "visibility" => sub.visibility = short(data),
            "image" if !data.is_empty() => image = Some((field.data, field.filename)),
            _ => {}
        }
    }
    if let Some((range, filename)) = image {
        // Usually the image is nearly the whole body, and sharing that buffer
        // avoids copying it. Otherwise copy, so the rest can be freed.
        let data = if range.len() >= body.data.len() / 10 * 9 {
            Bytes::from_owner(body).slice(range)
        } else {
            let reservation = reserve(range.len())?;
            Bytes::from_owner(Counted { data: body.data[range].to_vec(), reservation })
        };
        sub.image = Some((data, filename));
    }
    Ok(sub)
}

/// How long to keep the paste. The custom field wins when it is filled in.
fn resolve_ttl(state: &AppState, sub: &Submission) -> Result<Duration, CreateError> {
    let max = state.config.max_ttl_mins();
    let given = if sub.ttl_custom.is_empty() { &sub.ttl } else { &sub.ttl_custom };
    if given.is_empty() {
        return Ok(Duration::from_secs(state.config.default_ttl_mins * 60));
    }
    match given.parse::<u64>() {
        Ok(mins) if (1..=max).contains(&mins) => Ok(Duration::from_secs(mins * 60)),
        _ => reject(
            StatusCode::BAD_REQUEST,
            format!("Choose how long to keep the paste, from 1 to {max} minutes."),
        ),
    }
}

/// Check a submission and store it. On success the content has been taken out
/// of `sub`; on failure it is still there, to show the form again.
async fn store(state: &AppState, sub: &mut Submission, authed: bool) -> Result<String, CreateError> {
    let has_text = sub.text.as_ref().is_some_and(|t| !t.text.trim().is_empty());
    if has_text && sub.image.is_some() {
        return reject(StatusCode::BAD_REQUEST, "A paste is either text or an image. Remove one of them.");
    }
    if !has_text && sub.image.is_none() {
        return reject(StatusCode::BAD_REQUEST, "Nothing to save yet. Type some text or add an image.");
    }
    if let Some((data, _)) = &sub.image {
        if data.len() > state.config.max_image_size {
            return too_large(state);
        }
        if image::detect(data).is_none() {
            return reject(
                StatusCode::BAD_REQUEST,
                "This file can’t be used. Choose a PNG, JPEG, GIF or WebP image.",
            );
        }
    }
    let ttl = resolve_ttl(state, sub)?;
    let private = match sub.visibility.as_str() {
        _ if state.config.lockdown => true,
        "public" => false,
        "private" => true,
        _ => return reject(StatusCode::BAD_REQUEST, "Choose public or private to continue."),
    };
    if private && !authed {
        return reject(StatusCode::UNAUTHORIZED, "You need to be logged in to save this.");
    }

    let now = Instant::now();
    let max_pastes = if authed { state.config.max_pastes } else { state.config.anonymous_pastes() };
    let mut pastes = state.pastes.write().await;
    if pastes.len() >= max_pastes {
        pastes.retain(|_, e| e.expires_at > now);
    }
    if pastes.len() >= max_pastes {
        warn!(max_pastes, "create rejected: too many pastes");
        return no_space();
    }

    let content = if let Some((data, filename)) = sub.image.take() {
        let mime = image::detect(&data).unwrap_or("application/octet-stream");
        PasteContent::Image { filename: image::clean_filename(filename.as_deref(), mime), data, mime }
    } else if let Some(blob) = sub.text.take() {
        PasteContent::Text(Arc::new(blob))
    } else {
        return reject(StatusCode::BAD_REQUEST, "Nothing to save yet.");
    };
    let (kind, bytes) = match &content {
        PasteContent::Text(blob) => ("text", blob.text.len()),
        PasteContent::Image { data, .. } => ("image", data.len()),
    };
    let id = loop {
        let id = nanoid::nanoid!(ID_LEN);
        if !pastes.contains_key(&id) {
            break id;
        }
    };
    pastes.insert(id.clone(), PasteEntry { content, private, created_at: now, expires_at: now + ttl });
    info!(kind, bytes, private, ttl_secs = ttl.as_secs(), total_pastes = pastes.len(), "paste created");
    Ok(id)
}

async fn create_paste(State(state): AppStateRef, headers: HeaderMap, body: Body) -> Response {
    // Our own script asks for text/plain and shows the message in place
    let plain = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain"));
    let content_type = headers.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let length = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok());
    let authed = logged_in(&state, &headers);

    let mut sub = Submission::default();
    let result = if state.config.lockdown && !authed {
        upload::discard(body).await;
        reject(StatusCode::UNAUTHORIZED, "You need to be logged in to save this.")
    } else {
        let limit = if authed { state.config.max_total_bytes } else { state.config.anonymous_bytes() };
        let reservation = Reservation::new(&state.budget);
        let parsed = match upload::read(body, length, state.config.max_body(), reservation, limit).await {
            Ok(body) => parse_submission(&state, content_type, body, limit),
            Err(ReadError::TooLarge) => too_large(&state),
            Err(ReadError::NoSpace) => no_space(),
            Err(ReadError::TimedOut) => reject(StatusCode::REQUEST_TIMEOUT, "The upload stalled. Try again."),
            Err(ReadError::Aborted) => reject(StatusCode::BAD_REQUEST, "The upload was interrupted. Try again."),
        };
        match parsed {
            Ok(parsed) => {
                sub = parsed;
                store(&state, &mut sub, authed).await
            }
            Err(e) => Err(e),
        }
    };

    match result {
        Ok(id) => {
            let url = format!("{}/{id}", state.config.prefix);
            if plain {
                (StatusCode::CREATED, url).into_response()
            } else {
                Redirect::to(&url).into_response()
            }
        }
        Err(CreateError { status, mut message }) => {
            warn!(status = status.as_u16(), message, "create rejected");
            if plain {
                return (status, message).into_response();
            }
            let text = match sub.text.take() {
                Some(blob) if blob.text.len() <= MAX_REDISPLAY => blob.text,
                Some(_) => {
                    message.push_str(" Use your browser’s Back button to get your text back.");
                    String::new()
                }
                None => String::new(),
            };
            let draft = Draft {
                text,
                ttl: Some(sub.ttl),
                ttl_custom: sub.ttl_custom,
                visibility: sub.visibility,
            };
            home(&state, authed, status, Some(&message), &draft).await
        }
    }
}

// ---- Dashboard ----

async fn home(state: &AppState, authed: bool, status: StatusCode, error: Option<&str>, draft: &Draft) -> Response {
    let nonce = nonce();
    let list = if authed {
        let now = Instant::now();
        let mut entries: Vec<_> = state
            .pastes
            .read()
            .await
            .iter()
            .filter(|(_, e)| e.expires_at > now)
            .map(|(id, e)| (id.clone(), e.clone()))
            .collect();
        entries.sort_by_key(|(_, e)| std::cmp::Reverse(e.created_at));
        templates::paste_list(&state.config, &entries)
    } else {
        String::new()
    };
    html(status, &nonce, templates::home_page(&state.config, &nonce, authed, error, draft, &list))
}

async fn dashboard(State(state): AppStateRef, headers: HeaderMap) -> Response {
    if !logged_in(&state, &headers) {
        return redirect_login(&state);
    }
    home(&state, true, StatusCode::OK, None, &Draft::default()).await
}

// ---- Viewing ----

/// The paste, if it exists, is still live, and this visitor may open it.
async fn find(state: &AppState, id: &str, authed: bool) -> Option<PasteEntry> {
    let entry = state.pastes.read().await.get(id).cloned()?;
    let visible = !(entry.private || state.config.lockdown) || authed;
    (entry.expires_at > Instant::now() && visible).then_some(entry)
}

fn unavailable(state: &AppState, authed: bool, id: &str) -> Response {
    let nonce = nonce();
    html(StatusCode::NOT_FOUND, &nonce, templates::unavailable_page(&state.config, &nonce, authed, id))
}

async fn get_paste(State(state): AppStateRef, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let authed = logged_in(&state, &headers);
    let Some(entry) = find(&state, &id, authed).await else {
        return unavailable(&state, authed, &id);
    };
    let nonce = nonce();
    let (before, after) = templates::paste_page(&state.config, &nonce, authed, &id, &entry);
    match entry.content {
        PasteContent::Text(blob) => html(StatusCode::OK, &nonce, Body::new(TextPage::new(before, blob, after))),
        PasteContent::Image { .. } => html(StatusCode::OK, &nonce, before + &after),
    }
}

struct SharedText(Arc<TextBlob>);

impl AsRef<[u8]> for SharedText {
    fn as_ref(&self) -> &[u8] {
        self.0.text.as_bytes()
    }
}

/// The content alone. The default policy from `security_headers` sandboxes it,
/// and its type is one of ours, so it can't act as a page on this origin.
async fn get_raw(State(state): AppStateRef, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let authed = logged_in(&state, &headers);
    let (mime, data) = match find(&state, &id, authed).await.map(|e| e.content) {
        Some(PasteContent::Text(blob)) => ("text/plain; charset=utf-8", Bytes::from_owner(SharedText(blob))),
        Some(PasteContent::Image { data, mime, .. }) => (mime, data),
        None => return unavailable(&state, authed, &id),
    };
    ([(header::CONTENT_TYPE, mime)], data).into_response()
}

async fn delete_paste(State(state): AppStateRef, headers: HeaderMap, Path(id): Path<String>) -> Response {
    if !logged_in(&state, &headers) {
        warn!(paste_id = ?id, "delete rejected: not logged in");
        return redirect_login(&state);
    }
    if state.pastes.write().await.remove(&id).is_some() {
        info!(paste_id = ?id, "paste deleted");
    }
    redirect_home(&state)
}

// ---- Logging in and out ----

#[derive(Deserialize)]
struct LoginQuery {
    /// Paste to return to afterwards.
    #[serde(default)]
    paste: String,
}

async fn login_page(State(state): AppStateRef, Query(query): Query<LoginQuery>) -> Response {
    let nonce = nonce();
    html(StatusCode::OK, &nonce, templates::login_page(&state.config, &nonce, None, "", &query.paste))
}

/// Takes the same time wherever the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn login_submit(State(state): AppStateRef, headers: HeaderMap, body: Bytes) -> Response {
    let (mut user, mut password, mut paste) = Default::default();
    for (key, value) in form::pairs(&body) {
        let value = form::percent_decode(value);
        match key.as_slice() {
            b"user" => user = value,
            b"password" => password = value,
            b"paste" => paste = String::from_utf8_lossy(&value).into_owned(),
            _ => {}
        }
    }
    let ip = client_ip(&headers);
    if !(same(&user, state.config.user.as_bytes()) & same(&password, state.config.password.as_bytes())) {
        warn!(ip = %ip, "login failed");
        let nonce = nonce();
        let page = templates::login_page(
            &state.config,
            &nonce,
            Some("Wrong username or password."),
            &String::from_utf8_lossy(&user),
            &paste,
        );
        return html(StatusCode::UNAUTHORIZED, &nonce, page);
    }
    info!(ip = %ip, "logged in");
    for old in session_tokens(&headers) {
        state.sessions.remove(old);
    }
    let mut response = if templates::is_id(&paste) {
        Redirect::to(&format!("{}/{paste}", state.config.prefix)).into_response()
    } else {
        redirect_home(&state)
    };
    set_session_cookie(&state, &headers, &mut response, &state.sessions.create());
    response
}

async fn logout(State(state): AppStateRef, headers: HeaderMap) -> Response {
    for token in session_tokens(&headers) {
        state.sessions.remove(token);
    }
    let mut response = redirect_login(&state);
    set_session_cookie(&state, &headers, &mut response, "");
    response
}

async fn logout_all(State(state): AppStateRef, headers: HeaderMap) -> Response {
    if logged_in(&state, &headers) {
        state.sessions.clear();
        info!(ip = %client_ip(&headers), "logged out all devices");
    }
    logout(State(state), headers).await
}

/// Old bookmarks: logging out needs the button, so a link can't do it.
async fn logout_link(State(state): AppStateRef) -> Response {
    redirect_home(&state)
}

pub fn build_app(state: Arc<AppState>) -> Router {
    let prefix = state.config.prefix.clone();
    let inner = Router::new()
        .route("/", get(dashboard).post(create_paste))
        .route("/login", get(login_page).post(login_submit).layer(DefaultBodyLimit::max(MAX_LOGIN_BODY)))
        .route("/logout", get(logout_link).post(logout))
        .route("/logout-all", post(logout_all))
        .route("/{id}", get(get_paste))
        .route("/{id}/raw", get(get_raw))
        .route("/{id}/delete", post(delete_paste))
        .layer(middleware::from_fn_with_state(state.clone(), same_origin_posts))
        .with_state(state);

    let router = if prefix.is_empty() { inner } else { Router::new().nest(&prefix, inner) };
    router
        .layer(middleware::from_fn(strip_trailing_slash))
        .layer(middleware::from_fn(security_headers))
        .layer(middleware::from_fn(request_logger))
}

#[cfg(test)]
#[path = "handlers_tests.rs"]
mod tests;
