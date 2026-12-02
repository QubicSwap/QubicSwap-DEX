//! Serves the Exchange from one verified release for the lifetime of the app.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use libsodium_sys as sodium;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tauri::{
    http::{header, Method, Request, Response, StatusCode},
    utils::config::{Csp, CspDirectiveSources},
    Manager, UriSchemeContext, UriSchemeResponder, Url, Wry,
};
use tokio::sync::OnceCell;

// Preserve the app origin so upgrades retain existing Exchange WebView storage.
pub const SCHEME: &str = "tauri";
#[cfg(not(windows))]
const WEBVIEW_ORIGIN: &str = "tauri://localhost";
#[cfg(windows)]
const WEBVIEW_ORIGIN: &str = "http://tauri.localhost";

// Keep this feed available for installed apps when a new bridge version ships.
const DEFAULT_FEED: &str = "https://cdn.qubicswap.com/desktop/exchange/";
const MANIFEST_LIMIT: usize = 1024 * 1024;
const BRIDGE_VERSION: u32 = 2;
const INDEX: &str = "/index.html";
const UNAVAILABLE_HTML: &[u8] =
    b"<!doctype html><html lang=en><meta charset=utf-8><meta name=color-scheme content=dark><title>QubicSwap</title>";
type PublicKey = [u8; sodium::crypto_sign_ed25519_PUBLICKEYBYTES as usize];
type Signature = [u8; sodium::crypto_sign_ed25519_BYTES as usize];

struct Feed {
    base: Url,
    key: PublicKey,
    client: reqwest::Client,
}

pub struct ExchangeAssets {
    feed: Result<Feed, &'static str>,
    release: OnceCell<Result<Release, &'static str>>,
}

#[derive(Deserialize)]
struct Envelope {
    manifest: Box<RawValue>,
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    format_version: u32,
    release: String,
    bridge_version: u32,
    assets: HashMap<String, Asset>,
}

#[derive(Deserialize)]
struct Asset {
    sha256: String,
    length: usize,
}

pub fn allows_navigation(url: &Url) -> bool {
    url.as_str()
        .strip_prefix(WEBVIEW_ORIGIN)
        .is_some_and(|path| path.is_empty() || path.starts_with(['/', '?', '#']))
}

fn feed_base(value: &str) -> Result<Url, &'static str> {
    let base = Url::parse(value).map_err(|_| "Invalid Exchange feed URL")?;
    let requested_host = value
        .strip_prefix("http://")
        .and_then(|rest| rest.split([':', '/']).next());
    let loopback = matches!(
        (requested_host, base.host_str()),
        (Some("127.0.0.1"), Some("127.0.0.1")) | (Some("localhost"), Some("localhost"))
    );
    if (base.scheme() != "https" && !loopback)
        || base.host().is_none()
        || !base.username().is_empty()
        || base.password().is_some()
        || base.query().is_some()
        || base.fragment().is_some()
        || !base.path().ends_with('/')
    {
        return Err("Exchange feed must be a trailing-slash HTTPS or local loopback base URL");
    }
    Ok(base)
}

impl Feed {
    fn configured() -> Result<Self, &'static str> {
        let base = feed_base(option_env!("QUBIC_EXCHANGE_FEED_URL").unwrap_or(DEFAULT_FEED))?;
        let key = option_env!("QUBIC_EXCHANGE_PUBLIC_KEY")
            .ok_or("Exchange publisher public key is missing")?;
        let key = URL_SAFE_NO_PAD
            .decode(key)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("Invalid Exchange publisher public key")?;
        let mut client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(12));
        if base.scheme() == "http" {
            client = client.no_proxy();
            if base.host_str() == Some("localhost") {
                client = client.resolve_to_addrs(
                    "localhost",
                    &[
                        SocketAddr::from((Ipv6Addr::LOCALHOST, 0)),
                        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                    ],
                );
            }
        }
        let client = client
            .build()
            .map_err(|_| "Could not set up Exchange HTTP")?;
        Ok(Self { base, key, client })
    }

    async fn download(&self, name: &str, limit: usize) -> Result<Vec<u8>, &'static str> {
        let url = self
            .base
            .join(name)
            .map_err(|_| "Invalid Exchange object URL")?;
        let mut response = self
            .client
            .get(url)
            .header(header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|_| "Exchange download failed")?;
        if response.status() != StatusCode::OK
            || response.headers().contains_key(header::CONTENT_ENCODING)
        {
            return Err("Exchange feed did not return a plain 200 response");
        }
        if response
            .content_length()
            .is_some_and(|length| length > limit as u64)
        {
            return Err("Exchange download exceeds its allowed size");
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Exchange download interrupted")?
        {
            if chunk.len() > limit - body.len() {
                return Err("Exchange download exceeds its allowed size");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }
}

impl Release {
    fn verify(bytes: &[u8], key: &PublicKey) -> Result<Self, &'static str> {
        let envelope: Envelope =
            serde_json::from_slice(bytes).map_err(|_| "Invalid Exchange release envelope")?;
        let signature: Signature = URL_SAFE_NO_PAD
            .decode(&envelope.signature)
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or("Invalid Exchange release signature encoding")?;
        let manifest = envelope.manifest.get().as_bytes();
        // SAFETY: The signature, message and pinned key have the lengths passed to libsodium.
        let valid = unsafe {
            sodium::sodium_init() >= 0
                && sodium::crypto_sign_ed25519_verify_detached(
                    signature.as_ptr(),
                    manifest.as_ptr(),
                    manifest.len() as u64,
                    key.as_ptr(),
                ) == 0
        };
        if !valid {
            return Err("Exchange release signature did not verify");
        }
        let release: Self =
            serde_json::from_slice(manifest).map_err(|_| "Invalid Exchange release manifest")?;
        if release.format_version != 1 || release.bridge_version != BRIDGE_VERSION {
            return Err("Exchange release is incompatible with this app");
        }
        if !release.assets.contains_key(INDEX)
            || release.assets.values().any(|asset| {
                asset.sha256.len() != 64
                    || !asset
                        .sha256
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        {
            return Err("Invalid Exchange asset map");
        }
        Ok(release)
    }
}

impl Asset {
    fn verify(&self, body: &[u8]) -> Result<(), &'static str> {
        if body.len() != self.length || format!("{:x}", Sha256::digest(body)) != self.sha256 {
            return Err("Exchange asset did not match its signed length and hash");
        }
        Ok(())
    }
}

impl ExchangeAssets {
    pub fn new() -> Self {
        Self {
            feed: Feed::configured(),
            release: OnceCell::new(),
        }
    }

    async fn load(&self, path: &str) -> Result<Option<Vec<u8>>, &'static str> {
        let feed = self.feed.as_ref().map_err(|error| *error)?;
        let release = self
            .release
            .get_or_init(|| async {
                let envelope = feed.download("release.json", MANIFEST_LIMIT).await?;
                let release = Release::verify(&envelope, &feed.key)?;
                eprintln!("Using Exchange release {}", release.release);
                Ok(release)
            })
            .await
            .as_ref()
            .map_err(|error| *error)?;
        let Some(asset) = release.assets.get(path) else {
            return Ok(None);
        };
        let body = feed
            .download(&format!("objects/{}", asset.sha256), asset.length)
            .await?;
        asset.verify(&body)?;
        Ok(Some(body))
    }
}

fn index_request(request: &Request<Vec<u8>>) -> bool {
    let path = request.uri().path();
    path.is_empty()
        || path == "/"
        || path == INDEX
        || (!path.starts_with("/assets/")
            && !path.rsplit('/').next().unwrap_or_default().contains('.')
            && request.headers().get(header::ACCEPT).is_some_and(|header| {
                header
                    .to_str()
                    .is_ok_and(|accept| accept.contains("text/html"))
            }))
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("mp3") => "audio/mpeg",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

pub fn serve(
    ctx: UriSchemeContext<'_, Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let response = Response::builder()
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, WEBVIEW_ORIGIN)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if request.uri().scheme_str() != Some(SCHEME)
        || request
            .uri()
            .authority()
            .map(|authority| authority.as_str())
            != Some("localhost")
        || request.method() != Method::GET
    {
        responder.respond(
            response
                .status(StatusCode::NOT_FOUND)
                .body(Vec::new())
                .unwrap(),
        );
        return;
    }

    let app = ctx.app_handle().clone();
    match ctx.webview_label() {
        "wallet" => {
            let asset = app
                .asset_resolver()
                .get_for_scheme(request.uri().path().to_owned(), false);
            let response = match asset {
                Some(asset) => {
                    let mut response = response.header(header::CONTENT_TYPE, asset.mime_type);
                    if let Some(csp) = asset.csp_header {
                        response = response.header(header::CONTENT_SECURITY_POLICY, csp);
                    }
                    response.body(asset.bytes)
                }
                None => response.status(StatusCode::NOT_FOUND).body(Vec::new()),
            };
            responder.respond(response.expect("valid Wallet response"));
        }
        "main" => {
            tauri::async_runtime::spawn(async move {
                let is_index = index_request(&request);
                let path = if is_index {
                    INDEX
                } else {
                    request.uri().path()
                };
                let assets = app.state::<ExchangeAssets>();
                let (status, body) = match assets.load(path).await {
                    Ok(Some(bytes)) => (StatusCode::OK, bytes),
                    Ok(None) => (StatusCode::NOT_FOUND, Vec::new()),
                    Err(error) => {
                        eprintln!("Exchange {path}: {error}");
                        if is_index {
                            (StatusCode::OK, UNAVAILABLE_HTML.to_vec())
                        } else {
                            (StatusCode::BAD_GATEWAY, Vec::new())
                        }
                    }
                };
                let mut csp: HashMap<String, CspDirectiveSources> = app
                    .config()
                    .app
                    .security
                    .csp
                    .clone()
                    .expect("Exchange CSP configured")
                    .into();
                csp.insert(
                    "frame-src".into(),
                    CspDirectiveSources::Inline("'none'".into()),
                );
                csp.insert(
                    "worker-src".into(),
                    CspDirectiveSources::Inline("'none'".into()),
                );
                responder.respond(
                    response
                        .status(status)
                        .header(header::CONTENT_TYPE, content_type(path))
                        .header(header::CONTENT_SECURITY_POLICY, Csp::from(csp).to_string())
                        .body(body)
                        .expect("valid Exchange response"),
                );
            });
        }
        _ => responder.respond(
            response
                .status(StatusCode::NOT_FOUND)
                .body(Vec::new())
                .unwrap(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn signed_release(bridge_version: u32) -> (Vec<u8>, PublicKey) {
        let manifest = json!({
            "formatVersion": 1,
            "release": "synthetic",
            "bridgeVersion": bridge_version,
            "assets": {
                INDEX: {
                    "sha256": format!("{:x}", Sha256::digest(b"verified")),
                    "length": b"verified".len(),
                }
            },
        })
        .to_string();
        let mut key = [0; sodium::crypto_sign_ed25519_PUBLICKEYBYTES as usize];
        let mut secret =
            zeroize::Zeroizing::new([0; sodium::crypto_sign_ed25519_SECRETKEYBYTES as usize]);
        let mut signature = [0; sodium::crypto_sign_ed25519_BYTES as usize];
        // SAFETY: These fixed-size buffers match the Ed25519 API's input and output lengths.
        unsafe {
            assert!(sodium::sodium_init() >= 0);
            assert_eq!(
                sodium::crypto_sign_ed25519_keypair(key.as_mut_ptr(), secret.as_mut_ptr()),
                0
            );
            assert_eq!(
                sodium::crypto_sign_ed25519_detached(
                    signature.as_mut_ptr(),
                    std::ptr::null_mut(),
                    manifest.as_ptr(),
                    manifest.len() as u64,
                    secret.as_ptr(),
                ),
                0
            );
        }
        let signature = URL_SAFE_NO_PAD.encode(signature);
        (
            format!(r#"{{"manifest":{manifest},"signature":"{signature}"}}"#).into_bytes(),
            key,
        )
    }

    #[test]
    fn signature_covers_the_exact_manifest_and_requires_the_pinned_key() {
        let (envelope, key) = signed_release(BRIDGE_VERSION);
        assert!(Release::verify(&envelope, &key).is_ok());
        let changed = String::from_utf8(envelope.clone())
            .unwrap()
            .replace("synthetic", "other");
        let (_, wrong_key) = signed_release(BRIDGE_VERSION);
        let unsigned = br#"{"manifest":{"formatVersion":1}}"#;
        assert!(Release::verify(unsigned, &key).is_err());
        assert!(Release::verify(changed.as_bytes(), &key).is_err());
        assert!(Release::verify(&envelope, &wrong_key).is_err());
    }

    #[test]
    fn signed_release_requires_the_current_bridge_and_exact_asset_bytes() {
        let (incompatible, key) = signed_release(BRIDGE_VERSION + 1);
        assert_eq!(
            Release::verify(&incompatible, &key).err(),
            Some("Exchange release is incompatible with this app"),
        );
        let (envelope, key) = signed_release(BRIDGE_VERSION);
        let release = Release::verify(&envelope, &key).unwrap();
        let asset = &release.assets[INDEX];
        assert!(asset.verify(b"verified").is_ok());
        assert!(asset.verify(b"modified").is_err());
        assert!(asset.verify(b"short").is_err());
    }

    #[test]
    fn accepts_https_and_explicit_local_feed_bases() {
        assert!(feed_base(DEFAULT_FEED).is_ok());
        assert!(feed_base("http://127.0.0.1:8765/feed/").is_ok());
        assert!(feed_base("http://localhost:5173/__desktop-exchange/").is_ok());
        for url in [
            "http://example.com/",
            "http://localhost.example.com:5173/",
            "http://localhost@127.0.0.1:5173/",
            "http://127.1:8765/",
            "http://127.0.0.2:8765/",
            "http://[::1]:8765/",
            "https://user@example.com/",
            "https://example.com/feed",
        ] {
            assert!(feed_base(url).is_err(), "{url}");
        }
    }

    #[test]
    fn history_fallback_only_serves_document_routes() {
        for (path, accept, expected) in [
            ("/", "*/*", true),
            ("/wallet", "text/html,application/xhtml+xml", true),
            ("/eco/tokens/QUS", "text/html", true),
            ("/orders/QTC?from=market", "text/html", true),
            ("/assets/unlisted.js", "text/html", false),
            ("/assets/unlisted", "text/html", false),
            ("/other", "*/*", false),
        ] {
            let request = Request::builder()
                .uri(path)
                .header(header::ACCEPT, accept)
                .body(Vec::new())
                .unwrap();
            assert_eq!(index_request(&request), expected, "{path}");
        }
        let initial = Request::builder()
            .uri("tauri://localhost")
            .body(Vec::new())
            .unwrap();
        assert!(index_request(&initial));
    }

    #[test]
    fn navigation_keeps_the_existing_tauri_origin() {
        for url in [
            WEBVIEW_ORIGIN.to_owned(),
            format!("{WEBVIEW_ORIGIN}/orders/QUS"),
            format!("{WEBVIEW_ORIGIN}/wallet"),
        ] {
            assert!(allows_navigation(&Url::parse(&url).unwrap()), "{url}");
        }
        for url in [
            format!("{WEBVIEW_ORIGIN}.example/"),
            format!("{WEBVIEW_ORIGIN}:9999/"),
            "https://qubicswap.com/".into(),
            "http://127.0.0.1:8765/".into(),
        ] {
            assert!(!allows_navigation(&Url::parse(&url).unwrap()), "{url}");
        }
    }
}
