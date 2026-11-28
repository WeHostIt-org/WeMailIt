//! Request extractors and cookie helpers.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use axum::{
    body::Bytes,
    extract::{ConnectInfo, FromRequest, FromRequestParts, Request},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
};
use serde::de::DeserializeOwned;

use super::error::{AppError, ErrorCode};
use crate::settings::FieldError;
use crate::AppState;

/// Maximum accepted JSON body size.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// Name of the CSRF header.
pub const CSRF_HEADER: &str = "x-csrf-token";

/// Name of the header the mail window sends on a read it makes by itself (it
/// loads the lists again after a sync by itself), not because the person did
/// something. Only the routes marked [`RouteInfo::passive_when_asked`] honour it,
/// and only on `GET`: the session is then checked without refreshing its idle
/// time (see [`RouteInfo::passive`]). It never weakens a check.
///
/// [`RouteInfo::passive_when_asked`]: super::RouteInfo::passive_when_asked
/// [`RouteInfo::passive`]: super::RouteInfo::passive
pub const PASSIVE_HEADER: &str = "x-passive-request";

/// The only value of [`PASSIVE_HEADER`] that asks for a passive check.
pub const PASSIVE_HEADER_VALUE: &str = "1";

/// Whether the request carries [`PASSIVE_HEADER`] with [`PASSIVE_HEADER_VALUE`].
pub fn asks_passive(headers: &HeaderMap) -> bool {
    headers
        .get(PASSIVE_HEADER)
        .is_some_and(|v| v.as_bytes() == PASSIVE_HEADER_VALUE.as_bytes())
}

/// A JSON body. Unlike `axum::Json`, rejections use the API error body and never
/// echo submitted values (serde messages can contain them, e.g. a password sent in
/// the wrong field); only the path of the offending field is reported.
#[derive(Debug)]
pub struct ApiJson<T>(pub T);

impl<T: DeserializeOwned> FromRequest<AppState> for ApiJson<T> {
    type Rejection = AppError;

    async fn from_request(req: Request, state: &AppState) -> Result<Self, Self::Rejection> {
        require_json(req.headers())?;
        let bytes = Bytes::from_request(req, state).await.map_err(|rej| {
            if rej.status() == StatusCode::PAYLOAD_TOO_LARGE {
                payload_too_large()
            } else {
                unreadable_body()
            }
        })?;
        parse_json(&bytes).map(Self)
    }
}

/// `415 unsupported_media_type` unless the `Content-Type` is `application/json`.
///
/// # Errors
///
/// The `415` answer.
pub fn require_json(headers: &HeaderMap) -> Result<(), AppError> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|v| v.trim().to_ascii_lowercase())
        .is_some_and(|v| v == "application/json");
    if is_json {
        Ok(())
    } else {
        Err(AppError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ErrorCode::UnsupportedMediaType,
            "Send the body as application/json.",
        ))
    }
}

/// `413 payload_too_large`.
pub fn payload_too_large() -> AppError {
    AppError::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        ErrorCode::PayloadTooLarge,
        "The request body is too large.",
    )
}

/// `400 invalid_body` for a body that could not be read.
pub fn unreadable_body() -> AppError {
    AppError::new(
        StatusCode::BAD_REQUEST,
        ErrorCode::InvalidBody,
        "The request body could not be read.",
    )
}

/// Parses a JSON body like [`ApiJson`]: `400 invalid_body` naming only the path of
/// the offending field, never a submitted value.
///
/// # Errors
///
/// The `400` answer.
pub fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, AppError> {
    let de = &mut serde_json::Deserializer::from_slice(bytes);
    match serde_path_to_error::deserialize::<_, T>(de) {
        Ok(v) => Ok(v),
        Err(err) => {
            let path = err.path().to_string();
            let syntax = err.inner().is_syntax() || err.inner().is_eof();
            let (message, fields) = if syntax || path == "." {
                (
                    "The request body is not valid JSON or is missing required fields.".to_owned(),
                    None,
                )
            } else {
                (
                    format!("The field {path} is missing, unknown or has the wrong type."),
                    Some(vec![FieldError {
                        field: path,
                        code: "invalid".to_owned(),
                        message: "Missing, unknown or wrong type.".to_owned(),
                    }]),
                )
            };
            Err(AppError::Api {
                status: StatusCode::BAD_REQUEST,
                body: super::error::ApiError {
                    code: ErrorCode::InvalidBody,
                    message,
                    fields,
                    retry_after_seconds: None,
                },
            })
        }
    }
}

/// The client's IP address (see [`crate::net`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self(client_ip(parts, state).await))
    }
}

/// Resolves the client address. Without connection info (which `main` always
/// provides) every request shares one throttling bucket, which only errs on the side
/// of throttling more. A request that looks like it came through an unlisted reverse
/// proxy is reported once (see [`crate::net::looks_like_untrusted_proxy`]).
pub async fn client_ip(parts: &mut Parts, state: &AppState) -> IpAddr {
    let peer = ConnectInfo::<SocketAddr>::from_request_parts(parts, state)
        .await
        .map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |ConnectInfo(a)| a.ip());
    if !state.untrusted_proxy_seen()
        && crate::net::looks_like_untrusted_proxy(state.trusted_proxies(), peer, &parts.headers)
    {
        state.note_untrusted_proxy(peer.to_canonical());
    }
    state.trusted_proxies().client_ip(peer, &parts.headers)
}

/// [`client_ip`] of a whole request (the mail guard, which has no `Parts`).
pub async fn request_client_ip(req: &mut axum::extract::Request, state: &AppState) -> IpAddr {
    let (mut parts, body) = std::mem::take(req).into_parts();
    let ip = client_ip(&mut parts, state).await;
    *req = axum::extract::Request::from_parts(parts, body);
    ip
}

/// The value of cookie `name`, if it appears exactly once. Duplicates are treated as
/// absent so a cookie injected under the same name cannot shadow the real one.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found = None;
    for value in headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else { continue };
        for pair in value.split(';') {
            if let Some((k, v)) = pair.trim().split_once('=') {
                if k.trim() == name {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(v.trim().trim_matches('"').to_owned());
                }
            }
        }
    }
    found.filter(|v| !v.is_empty() && v.len() <= 128)
}

/// Cookie attributes.
#[derive(Debug, Clone, Copy)]
pub struct CookieSpec {
    /// Name.
    pub name: &'static str,
    /// `SameSite` value.
    pub same_site: &'static str,
    /// Add `Secure`.
    pub secure: bool,
}

/// A `Set-Cookie` value that sets `value` for `max_age` seconds.
pub fn set_cookie(spec: CookieSpec, value: &str, max_age: i64) -> HeaderValue {
    let secure = if spec.secure { "; Secure" } else { "" };
    let s = format!(
        "{}={value}; Path=/; HttpOnly; SameSite={}; Max-Age={}{secure}",
        spec.name,
        spec.same_site,
        max_age.max(0)
    );
    // Token values are base64url, so this cannot fail; fall back to clearing.
    HeaderValue::from_str(&s).unwrap_or_else(|_| clear_cookie(spec))
}

/// A `Set-Cookie` value that deletes the cookie.
pub fn clear_cookie(spec: CookieSpec) -> HeaderValue {
    let secure = if spec.secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{}=; Path=/; HttpOnly; SameSite={}; Max-Age=0{secure}",
        spec.name, spec.same_site
    ))
    .unwrap_or(HeaderValue::from_static("invalid=; Max-Age=0"))
}

/// The CSRF header value, if present and printable.
pub fn csrf_header(headers: &HeaderMap) -> Option<&str> {
    headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_parsing_rejects_duplicates() {
        let mut h = HeaderMap::new();
        h.append(
            header::COOKIE,
            HeaderValue::from_static("a=1; sid=abc; b=2"),
        );
        assert_eq!(cookie(&h, "sid").as_deref(), Some("abc"));
        assert_eq!(cookie(&h, "nope"), None);
        h.append(header::COOKIE, HeaderValue::from_static("sid=evil"));
        assert_eq!(cookie(&h, "sid"), None);
    }

    #[test]
    fn set_cookie_attributes() {
        let spec = CookieSpec {
            name: "__Host-x",
            same_site: "Lax",
            secure: true,
        };
        assert_eq!(
            set_cookie(spec, "tok", 60).to_str().unwrap(),
            "__Host-x=tok; Path=/; HttpOnly; SameSite=Lax; Max-Age=60; Secure"
        );
        assert_eq!(
            clear_cookie(spec).to_str().unwrap(),
            "__Host-x=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0; Secure"
        );
    }
}
