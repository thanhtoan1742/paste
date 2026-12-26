# paste

A minimalist, self-hosted pastebin written in Rust.

Text and image pastes are stored in memory and expire after a configurable time. No database, no JavaScript framework, no external assets.

## Features

- Every paste is explicitly public (anyone with the link) or private (only when logged in)
- Text with line numbers, links and per-line copy; PNG, JPEG, GIF and WebP images
- Images from the file picker, camera, clipboard or drag and drop, with upload progress
- Links inside a paste ask for confirmation and show where they really lead
- Works without JavaScript, on phones, and in dark mode
- Fixed memory use: pastes and uploads in progress share one limit
- Strict Content-Security-Policy; image types are detected from the data

## Usage

```sh
cp paste.example.toml paste.toml
cargo run
```

A config file is required: `paste.toml` in the working directory, or `--config <path>`. The server listens on `0.0.0.0:3000` by default.

## Routes

| Method | Path | Description |
|--------|------|-------------|
| GET | `/` | Form and list of active pastes (requires login) |
| POST | `/` | Create a paste (see below) |
| GET | `/{id}` | View a paste |
| GET | `/{id}/raw` | The text or image alone |
| POST | `/{id}/delete` | Delete a paste (requires login) |
| GET, POST | `/login` | Log in |
| POST | `/logout` | End this session |
| POST | `/logout-all` | End every session (requires login) |

### Creating from a script

Form fields, url-encoded or multipart:

- `content` (text) or `image` (file, multipart only)
- `visibility`: `public` or `private`. Required, there is no default. `private` needs a session.
- `ttl` or `ttl_custom`: minutes to keep the paste (optional)

```sh
curl -H 'Accept: text/plain' --data-urlencode content@notes.txt -d visibility=public https://example.com/paste
```

With `Accept: text/plain` the reply is the new paste's path, or a one-line error. Without it, the reply is a redirect or an HTML page.

## Authentication

Logging in creates a random session, kept in memory, with an `HttpOnly` cookie limited to the configured `prefix`. The session ends on logout, when the browser is closed, after `session_idle_mins` without activity, after `session_ttl_secs` at the latest, and when the server restarts. "Log out all devices" on the dashboard ends every session.

Without a login, private, expired and unknown pastes all give the same "not available" page.

With `lockdown = true` every paste is private and creating one requires login.

## Configuration

Every setting has a default. Unknown settings are an error.

```toml
bind = "0.0.0.0:3000"          # Listen address
prefix = ""                    # URL prefix (e.g. "/paste"), not stripped by the proxy
max_ttl_secs = 86400           # Longest a paste can be kept (24h)
default_ttl_mins = 15          # Preselected expiry
max_size = 8388608             # Max text size in bytes (8 MB)
max_image_size = 20971520      # Max image size in bytes (20 MB)
max_pastes = 512               # Max active pastes; 1/8 are kept for logged-in use
max_total_bytes = 67108864     # Memory for all pastes and uploads (64 MB); 1/4 is kept for logged-in use
lockdown = false               # Make everything private
user = "user"                  # Login username
password = "pass"              # Login password (plaintext)
session_idle_mins = 30         # Log out after this long without activity
session_ttl_secs = 28800       # Longest a login can last (8h)
# cookie_secure = true         # Default: follow the proxy's X-Forwarded-Proto
```

Allow the process about 60 MB more than `max_total_bytes`, so 128 MB with the default. At most 128 connections are served at once, and one on which nothing moves for two minutes is closed.

Behind Cloudflare, visitor addresses in the log come from `CF-Connecting-IP`. They are for information only: a request that doesn't pass through Cloudflare can claim any address.

HTTPS and HSTS are left to the reverse proxy.

Expired pastes are removed every 60 seconds, and sooner when their space is needed.

## Building

```sh
cargo build --release
```

## Testing

```sh
cargo test
```
