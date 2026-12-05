//! Preview Proxy Server Module
//!
//! Provides a separate HTTP server for serving preview iframe content.
//! This isolates preview content from the main application for security.
//!
//! The proxy listens on a separate port and routes requests based on the
//! Host header subdomain. A request to `{port}.localhost:{proxy_port}/path`
//! is forwarded to `localhost:{port}/path`.

use std::net::SocketAddr;

use axum::{
    body::Body,
    extract::{FromRequestParts, Request, ws::WebSocketUpgrade},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header, uri::Authority},
    response::{IntoResponse, Response},
};
use reqwest::Client;
use uuid::Uuid;
use ws_bridge::{UpstreamWsConnectError, WsBridgeError, bridge_axum_ws, connect_upstream_ws};

use crate::proxy_common::{
    build_local_upstream_url, extract_ws_protocols, normalized_proxy_path,
    should_forward_request_header,
};

pub mod api;
mod proxy_common;

#[derive(Clone)]
pub struct PreviewProxyService {
    http_client: Client,
}

impl Default for PreviewProxyService {
    fn default() -> Self {
        Self::new()
    }
}

impl PreviewProxyService {
    pub fn new() -> Self {
        let http_client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("failed to build preview proxy HTTP client");
        Self { http_client }
    }

    pub(crate) fn http_client(&self) -> &Client {
        &self.http_client
    }
}

fn env_flag_enabled(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        value == "1"
            || value.eq_ignore_ascii_case("true")
            || value.eq_ignore_ascii_case("yes")
            || value.eq_ignore_ascii_case("on")
    })
}
#[derive(Clone, Copy, Debug)]
struct PreviewTarget {
    port: u16,
    relay_host_id: Option<Uuid>,
}

#[derive(Debug, thiserror::Error)]
enum PreviewWsBridgeError {
    #[error(transparent)]
    Connect(#[from] UpstreamWsConnectError),
    #[error(transparent)]
    Bridge(#[from] WsBridgeError),
}

/// Headers that should be stripped from the proxied response.
///
/// The upstream CSP and `X-Frame-Options` would block the injected scripts and
/// stop Vibe Kanban from framing the preview, so they are replaced by
/// [`frame_ancestors_header`], which only lets Vibe Kanban's own UI frame it.
const STRIP_RESPONSE_HEADERS: &[&str] = &[
    "content-security-policy",
    "content-security-policy-report-only",
    "x-frame-options",
    "transfer-encoding",
    "connection",
    "content-encoding",
];

/// DevTools script injected before </body> in HTML responses.
/// Captures console, network, errors and sends via postMessage.
const DEVTOOLS_SCRIPT: &str = include_str!("devtools_script.js");

/// Bippy bundle script injected after <head> to install React DevTools hook
/// before React initializes. Provides fiber inspection utilities.
const BIPPY_BUNDLE: &str = include_str!("bippy_bundle.js");

/// Click-to-component detection script injected before </body>.
/// Enables inspect mode for detecting React component hierarchy.
const CLICK_TO_COMPONENT_SCRIPT: &str = include_str!("click_to_component_script.js");

/// Eruda DevTools initialization script. Initializes Eruda with dark theme
/// and listens for toggle commands from parent window.
const ERUDA_INIT: &str = include_str!("eruda_init.js");

/// Collect response headers to forward to the iframe response.
/// Keeps duplicate headers (e.g. `Set-Cookie`) by preserving each entry.
fn collect_response_headers(
    upstream_headers: &HeaderMap,
    is_html: bool,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut headers = Vec::new();

    for (name, value) in upstream_headers {
        let name_lower = name.as_str().to_ascii_lowercase();
        if STRIP_RESPONSE_HEADERS.contains(&name_lower.as_str()) {
            continue;
        }
        if is_html && name_lower == "content-length" {
            continue;
        }

        if let Ok(header_value) = HeaderValue::from_bytes(value.as_bytes()) {
            headers.push((name.clone(), header_value));
        }
    }

    headers
}

fn is_loopback_redirect_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "::1")
}

fn trim_wrapping_quotes(value: &str) -> &str {
    if value.len() < 2 {
        return value;
    }

    let bytes = value.as_bytes();
    let first = bytes[0];
    let last = bytes[value.len() - 1];
    let has_matching_double = first == b'"' && last == b'"';
    let has_matching_single = first == b'\'' && last == b'\'';

    if has_matching_double || has_matching_single {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn trim_trailing_redirect_punctuation(mut value: &str) -> &str {
    loop {
        let trimmed = value.trim_end();
        if trimmed.ends_with(',') || trimmed.ends_with(';') {
            value = trimmed[..trimmed.len() - 1].trim_end();
            continue;
        }
        return trimmed;
    }
}

fn normalize_redirect_like_url_token(value: &str) -> Option<String> {
    let mut candidate = value.trim();
    if candidate.is_empty() {
        return None;
    }

    candidate = trim_trailing_redirect_punctuation(candidate);

    loop {
        let unquoted = trim_wrapping_quotes(candidate).trim();
        if unquoted == candidate {
            break;
        }
        candidate = trim_trailing_redirect_punctuation(unquoted);
    }

    // We only rewrite plain URL tokens. Values containing spaces/quotes usually belong
    // to structured headers and must be left untouched.
    if candidate.is_empty()
        || candidate.chars().any(char::is_whitespace)
        || candidate.contains('"')
        || candidate.contains('\'')
    {
        return None;
    }

    Some(candidate.to_string())
}

fn normalize_refresh_url_token(raw_value: &str) -> &str {
    let without_trailing_punctuation = trim_trailing_redirect_punctuation(raw_value.trim());
    trim_wrapping_quotes(without_trailing_punctuation).trim()
}

fn proxy_host_label(target_port: u16, relay_host_id: Option<Uuid>) -> String {
    match relay_host_id {
        Some(host_id) => format!("{target_port}--{host_id}"),
        None => target_port.to_string(),
    }
}

fn preview_api_target_path(target_port: u16, path: &str, query: &str) -> String {
    let mut target_path = if path.is_empty() {
        format!("/api/preview/{target_port}")
    } else {
        format!("/api/preview/{target_port}/{path}")
    };

    if !query.is_empty() {
        target_path.push('?');
        target_path.push_str(query);
    }

    target_path
}

fn relay_preview_target_url(
    backend_addr: SocketAddr,
    host_id: Uuid,
    target_port: u16,
    normalized_path: &str,
    query_string: &str,
    scheme: &str,
) -> String {
    let relay_path = preview_api_target_path(target_port, normalized_path, query_string);

    format!(
        "{scheme}://{backend_addr}/api/host/{host_id}/{}",
        relay_path.trim_start_matches("/api/")
    )
}

fn rewrite_redirect_like_header_value(
    value: &str,
    target_port: u16,
    proxy_port: u16,
    relay_host_id: Option<Uuid>,
) -> Option<String> {
    let original_value = value.trim();
    if original_value.is_empty() {
        return None;
    }

    let normalized_value = normalize_redirect_like_url_token(original_value)?;

    // Relative redirects should stay relative so browser keeps current proxy origin.
    if (normalized_value.starts_with('/') && !normalized_value.starts_with("//"))
        || normalized_value.starts_with('?')
        || normalized_value.starts_with('#')
    {
        if normalized_value == original_value {
            return None;
        }
        return Some(normalized_value);
    }

    let mut parsed = if normalized_value.starts_with("//") {
        reqwest::Url::parse(&format!("http:{normalized_value}")).ok()?
    } else {
        reqwest::Url::parse(&normalized_value).ok()?
    };
    let host = parsed.host_str()?.to_ascii_lowercase();
    if !is_loopback_redirect_host(&host) {
        if normalized_value == original_value {
            return None;
        }
        return Some(normalized_value);
    }

    let parsed_port = parsed.port_or_known_default()?;
    if parsed_port != target_port {
        if normalized_value == original_value {
            return None;
        }
        return Some(normalized_value);
    }

    parsed.set_scheme("http").ok()?;
    parsed
        .set_host(Some(&format!(
            "{}.localhost",
            proxy_host_label(target_port, relay_host_id)
        )))
        .ok()?;
    parsed.set_port(Some(proxy_port)).ok()?;
    Some(parsed.to_string())
}

fn rewrite_refresh_header_value(
    value: &str,
    target_port: u16,
    proxy_port: u16,
    relay_host_id: Option<Uuid>,
) -> Option<String> {
    let mut segments: Vec<String> = value.split(';').map(|s| s.trim().to_string()).collect();
    if segments.len() < 2 {
        return None;
    }

    for segment in segments.iter_mut().skip(1) {
        let segment_lower = segment.to_ascii_lowercase();
        if !segment_lower.starts_with("url=") {
            continue;
        }

        let raw_value = segment[4..].trim();
        let raw_unquoted = normalize_refresh_url_token(raw_value);
        if raw_unquoted.is_empty() {
            continue;
        }

        if let Some(rewritten) =
            rewrite_redirect_like_header_value(raw_unquoted, target_port, proxy_port, relay_host_id)
        {
            *segment = format!("url={rewritten}");
            return Some(segments.join("; "));
        }
    }

    None
}

fn is_redirect_like_header_name(name_lower: &str) -> bool {
    name_lower == "location"
        || name_lower == "content-location"
        || name_lower == "refresh"
        || name_lower.contains("redirect")
        || name_lower.contains("rewrite")
}

fn rewrite_redirect_like_headers(
    headers: &mut [(HeaderName, HeaderValue)],
    target_port: u16,
    proxy_port: Option<u16>,
    relay_host_id: Option<Uuid>,
) {
    let Some(proxy_port) = proxy_port else {
        return;
    };

    for (name, value) in headers.iter_mut() {
        let name_lower = name.as_str().to_ascii_lowercase();
        if !is_redirect_like_header_name(&name_lower) {
            continue;
        }

        let Ok(value_str) = value.to_str() else {
            continue;
        };

        let rewritten = if name_lower == "refresh" {
            rewrite_refresh_header_value(value_str, target_port, proxy_port, relay_host_id)
        } else {
            rewrite_redirect_like_header_value(value_str, target_port, proxy_port, relay_host_id)
        };

        if let Some(rewritten) = rewritten
            && let Ok(rewritten_header) = HeaderValue::from_str(&rewritten)
        {
            *value = rewritten_header;
        }
    }
}

/// Parses the `Host` header as exactly `{port}.localhost[:proxy_port]` or
/// `{port}--{host_id}.localhost[:proxy_port]`. Anything else (bare IPs, other
/// domains, extra labels) is rejected.
fn extract_target_from_host(headers: &HeaderMap) -> Option<PreviewTarget> {
    let host = headers.get(header::HOST)?.to_str().ok()?;
    let authority: Authority = host.trim().parse().ok()?;
    let host_name = authority.host().trim_end_matches('.').to_ascii_lowercase();
    let label = host_name.strip_suffix(".localhost")?;
    let (port_str, relay_host_id) = match label.split_once("--") {
        Some((port_str, host_id_str)) => {
            let host_id = Uuid::parse_str(host_id_str).ok()?;
            (port_str, Some(host_id))
        }
        None => (label, None),
    };

    if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let port = port_str.parse::<u16>().ok()?;
    if port == 0 {
        return None;
    }
    Some(PreviewTarget {
        port,
        relay_host_id,
    })
}

/// Ports the preview proxy must never forward to on this machine: Vibe
/// Kanban's own server and the proxy itself. Proxying the server would put
/// its API on a preview origin, where any page that can run script there
/// could call it as a same-origin client.
pub fn is_reserved_preview_port(port: u16, backend_port: u16, proxy_port: u16) -> bool {
    port == 0 || port == backend_port || port == proxy_port
}

/// `Content-Security-Policy` sent with every proxied response, limiting who may
/// frame the preview. `frame_ancestors` is the source list, e.g.
/// `'self' http://localhost:3000`.
fn frame_ancestors_header(frame_ancestors: &str) -> Option<HeaderValue> {
    HeaderValue::from_str(&format!("frame-ancestors {frame_ancestors}")).ok()
}

/// Proxies a request to `{port}.localhost:{proxy_port}` to `localhost:{port}`.
///
/// `frame_ancestors` is the CSP source list of origins allowed to frame the
/// preview (Vibe Kanban's own UI).
pub async fn proxy_subdomain_request(
    service: &PreviewProxyService,
    backend_addr: SocketAddr,
    proxy_port: u16,
    frame_ancestors: &str,
    request: Request,
) -> Response {
    let target = match extract_target_from_host(request.headers()) {
        Some(port) => port,
        None => {
            return (StatusCode::BAD_REQUEST, "No valid port in Host subdomain").into_response();
        }
    };

    // Relay targets are checked by the remote host against its own ports.
    if target.relay_host_id.is_none()
        && is_reserved_preview_port(target.port, backend_addr.port(), proxy_port)
    {
        return (
            StatusCode::FORBIDDEN,
            "Previewing Vibe Kanban's own ports is not allowed",
        )
            .into_response();
    }

    let path = normalized_proxy_path(request.uri().path()).to_string();

    let mut response = proxy_impl(service, backend_addr, proxy_port, target, path, request).await;
    if let Some(csp) = frame_ancestors_header(frame_ancestors) {
        response
            .headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    response
}

async fn proxy_impl(
    service: &PreviewProxyService,
    backend_addr: SocketAddr,
    proxy_port: u16,
    target: PreviewTarget,
    path_str: String,
    request: Request,
) -> Response {
    let (mut parts, body) = request.into_parts();

    // Extract query string and subprotocols before WebSocket upgrade.
    // Both are required: Vite 6+ needs ?token= for auth, and checks
    // Sec-WebSocket-Protocol: vite-hmr before accepting the upgrade.
    let query_string = parts.uri.query().map(|q| q.to_string());
    let ws_protocols: Option<String> = extract_ws_protocols(&parts.headers);

    if let Ok(ws) = WebSocketUpgrade::from_request_parts(&mut parts, &()).await {
        tracing::debug!(
            "WebSocket upgrade request for path: {} -> localhost:{}",
            path_str,
            target.port
        );

        let ws = if let Some(ref protocols) = ws_protocols {
            let protocol_list: Vec<String> =
                protocols.split(',').map(|p| p.trim().to_string()).collect();
            ws.protocols(protocol_list)
        } else {
            ws
        };

        return ws
            .on_upgrade(move |client_socket| async move {
                if let Err(e) = handle_ws_proxy(
                    backend_addr,
                    client_socket,
                    target,
                    path_str,
                    query_string,
                    ws_protocols,
                )
                .await
                {
                    tracing::debug!("WebSocket proxy closed: {}", e);
                }
            })
            .into_response();
    }

    let request = Request::from_parts(parts, body);
    http_proxy_handler(service, backend_addr, proxy_port, target, path_str, request).await
}

async fn http_proxy_handler(
    service: &PreviewProxyService,
    backend_addr: SocketAddr,
    proxy_port: u16,
    target: PreviewTarget,
    path_str: String,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let method = parts.method;
    let headers = parts.headers;
    let original_uri = parts.uri;

    let query_string = original_uri.query().unwrap_or_default();
    let normalized_path = normalized_proxy_path(&path_str);

    let is_rsc_request = headers.contains_key(header::HeaderName::from_static("rsc"));
    let is_get_request = method == axum::http::Method::GET;

    let body_bytes = match axum::body::to_bytes(body, 50 * 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => {
            tracing::error!("Failed to read request body: {}", e);
            return (StatusCode::BAD_REQUEST, "Failed to read request body").into_response();
        }
    };
    let target_url = if let Some(host_id) = target.relay_host_id {
        relay_preview_target_url(
            backend_addr,
            host_id,
            target.port,
            normalized_path,
            query_string,
            "http",
        )
    } else {
        build_local_upstream_url("http", target.port, normalized_path, query_string)
    };

    let client = service.http_client();

    let mut req_builder = client.request(
        reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap_or(reqwest::Method::GET),
        &target_url,
    );

    for (name, value) in &headers {
        if should_forward_request_header(name.as_str())
            && let Ok(v) = value.to_str()
        {
            req_builder = req_builder.header(name.as_str(), v);
        }
    }

    if let Some(host) = headers.get(header::HOST)
        && let Ok(host_str) = host.to_str()
    {
        req_builder = req_builder.header("X-Forwarded-Host", host_str);
    }
    req_builder = req_builder.header("X-Forwarded-Proto", "http");
    req_builder = req_builder.header("Accept-Encoding", "identity");

    let forwarded_for = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1");
    req_builder = req_builder.header("X-Forwarded-For", forwarded_for);

    if !body_bytes.is_empty() {
        req_builder = req_builder.body(body_bytes.to_vec());
    }

    let response = match req_builder.send().await {
        Ok(response) => response,
        Err(error) => {
            tracing::debug!("Failed to proxy request to {}: {}", target_url, error);
            return (
                StatusCode::BAD_GATEWAY,
                format!("Dev server unreachable: {}", error),
            )
                .into_response();
        }
    };

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let is_html = content_type.contains("text/html");

    let mut response_headers = collect_response_headers(response.headers(), is_html);
    rewrite_redirect_like_headers(
        &mut response_headers,
        target.port,
        Some(proxy_port),
        target.relay_host_id,
    );

    let status = StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::OK);

    // RSC redirect interception — BEFORE is_html branch to catch all response types.
    // Response is 200 with x-nextjs-redirect header → convert to 307 so
    //   the browser follows it natively (V1 approach, now in correct location).
    if is_get_request && is_rsc_request {
        // Scenario 2: 200 with x-nextjs-redirect — convert to 307 (V1 approach, now before is_html)
        if !status.is_redirection() {
            let rsc_redirect_target = response_headers
                .iter()
                .find(|(name, _)| name.as_str().eq_ignore_ascii_case("x-nextjs-redirect"))
                .and_then(|(_, value)| value.to_str().ok())
                .map(|v| v.to_owned());

            if let Some(ref redirect_target) = rsc_redirect_target {
                // Consume body before building new response
                let _ = response.bytes().await;

                let mut builder = Response::builder().status(StatusCode::TEMPORARY_REDIRECT);
                for (name, value) in &response_headers {
                    builder = builder.header(name.clone(), value.clone());
                }
                if let Ok(location_value) = HeaderValue::from_str(redirect_target) {
                    builder = builder.header(header::LOCATION, location_value);
                }

                return builder.body(Body::empty()).unwrap_or_else(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to build RSC redirect response",
                    )
                        .into_response()
                });
            }
        }
    }

    if is_html {
        match response.bytes().await {
            Ok(body_bytes) => {
                let mut html = String::from_utf8_lossy(&body_bytes).to_string();

                // Inject bippy bundle after <head> (must load before React)
                if let Some(pos) = html.to_lowercase().find("<head>") {
                    let head_end = pos + "<head>".len();
                    let bippy_tag = format!("<script>{}</script>", BIPPY_BUNDLE);
                    html.insert_str(head_end, &bippy_tag);
                }

                // Inject Eruda CDN, init, devtools and click-to-component scripts before </body>
                if let Some(pos) = html.to_lowercase().rfind("</body>") {
                    let nav_script_disabled = env_flag_enabled("VK_PREVIEW_DISABLE_NAV_SCRIPT");
                    let scripts = if nav_script_disabled {
                        format!(
                            "<script src=\"https://cdn.jsdelivr.net/npm/eruda@3.4.3/eruda.js\"></script><script>{}</script><script>{}</script>",
                            ERUDA_INIT, CLICK_TO_COMPONENT_SCRIPT
                        )
                    } else {
                        format!(
                            "<script src=\"https://cdn.jsdelivr.net/npm/eruda@3.4.3/eruda.js\"></script><script>{}</script><script>{}</script><script>{}</script>",
                            ERUDA_INIT, DEVTOOLS_SCRIPT, CLICK_TO_COMPONENT_SCRIPT
                        )
                    };
                    html.insert_str(pos, &scripts);
                }

                let mut builder = Response::builder().status(status);
                for (name, value) in &response_headers {
                    builder = builder.header(name.clone(), value.clone());
                }

                builder.body(Body::from(html)).unwrap_or_else(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to build response",
                    )
                        .into_response()
                })
            }
            Err(e) => {
                tracing::error!("Failed to read HTML response: {}", e);
                (
                    StatusCode::BAD_GATEWAY,
                    "Failed to read response from dev server",
                )
                    .into_response()
            }
        }
    } else {
        // x-nextjs-redirect header already handled above (Path A)

        // For RSC GET requests, read body to detect redirect encoded in flight data
        if is_get_request && is_rsc_request {
            let body_bytes = response.bytes().await.unwrap_or_default();

            // V5: Detect redirect encoded in RSC flight data body
            if let Some(redirect_info) = detect_rsc_redirect_in_body(&body_bytes) {
                // Determine the final redirect URL
                let final_url = if redirect_info.url.starts_with("http://")
                    || redirect_info.url.starts_with("https://")
                {
                    // Absolute URL — rewrite to maintain proxy isolation
                    rewrite_redirect_like_header_value(
                        &redirect_info.url,
                        target.port,
                        proxy_port,
                        target.relay_host_id,
                    )
                    .unwrap_or_else(|| redirect_info.url.clone())
                } else {
                    // Relative URL — use as-is (browser resolves against proxy origin)
                    redirect_info.url.clone()
                };

                // Build redirect response with the status from the digest
                let redirect_status = StatusCode::from_u16(redirect_info.status_code)
                    .unwrap_or(StatusCode::TEMPORARY_REDIRECT);

                let mut builder = Response::builder().status(redirect_status);
                // Preserve all response headers (cookies, cache-control, etc.)
                for (name, value) in &response_headers {
                    builder = builder.header(name.clone(), value.clone());
                }
                // Set Location header
                if let Ok(location_value) = HeaderValue::from_str(&final_url) {
                    builder = builder.header(header::LOCATION, location_value);
                }

                return builder.body(Body::empty()).unwrap_or_else(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to build RSC flight redirect response",
                    )
                        .into_response()
                });
            }

            let mut builder = Response::builder().status(status);
            for (name, value) in &response_headers {
                builder = builder.header(name.clone(), value.clone());
            }

            builder.body(Body::from(body_bytes)).unwrap_or_else(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to build response",
                )
                    .into_response()
            })
        } else {
            let stream = response.bytes_stream();
            let body = Body::from_stream(stream);

            let mut builder = Response::builder().status(status);
            for (name, value) in &response_headers {
                builder = builder.header(name.clone(), value.clone());
            }

            builder.body(body).unwrap_or_else(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to build response",
                )
                    .into_response()
            })
        }
    }
}

async fn handle_ws_proxy(
    backend_addr: SocketAddr,
    client_socket: axum::extract::ws::WebSocket,
    target: PreviewTarget,
    path: String,
    query_string: Option<String>,
    ws_protocols: Option<String>,
) -> Result<(), PreviewWsBridgeError> {
    let normalized_path = normalized_proxy_path(&path);
    let query = query_string.as_deref().unwrap_or_default();
    let ws_url = if let Some(host_id) = target.relay_host_id {
        relay_preview_target_url(
            backend_addr,
            host_id,
            target.port,
            normalized_path,
            query,
            "ws",
        )
    } else {
        build_local_upstream_url("ws", target.port, normalized_path, query)
    };
    tracing::debug!("Connecting to dev server WebSocket: {}", ws_url);

    let (dev_server_ws, _selected_protocol) =
        connect_upstream_ws(ws_url, ws_protocols.as_deref()).await?;
    tracing::debug!("Connected to dev server WebSocket");

    bridge_axum_ws(client_socket, dev_server_ws).await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
struct RscRedirectInfo {
    url: String,
    redirect_type: String,
    status_code: u16,
}

/// Detects Next.js RSC redirect instructions encoded in flight data response bodies.
///
/// Next.js `redirect()` in Server Components serializes the redirect as an error
/// with digest `NEXT_REDIRECT;{type};{url};{statusCode};` inside the flight data.
/// This function scans the body for this pattern and extracts the redirect info.
///
/// Returns `None` if no redirect is found, if the body is too large (>1MB),
/// or if the digest format is invalid.
fn detect_rsc_redirect_in_body(body: &[u8]) -> Option<RscRedirectInfo> {
    // Skip bodies larger than 1MB
    if body.len() > 1_048_576 {
        return None;
    }

    let body_str = String::from_utf8_lossy(body);

    // Find the reliable marker: "digest":"NEXT_REDIRECT;
    let marker = "\"digest\":\"NEXT_REDIRECT;";
    let marker_pos = body_str.find(marker)?;

    // Extract the full digest value starting after '"digest":"'
    let digest_prefix = "\"digest\":\"";
    let digest_start = marker_pos + digest_prefix.len();
    let remaining = &body_str[digest_start..];

    // Find the closing unescaped quote
    let digest_end = remaining.find('"')?;
    let digest = &remaining[..digest_end];

    // Parse the digest: NEXT_REDIRECT;{type};{url};{statusCode};
    let parts: Vec<&str> = digest.split(';').collect();

    // Minimum: ["NEXT_REDIRECT", type, url, statusCode, ""]
    if parts.len() < 5 {
        return None;
    }

    if parts[0] != "NEXT_REDIRECT" {
        return None;
    }

    let redirect_type = parts[1];
    if redirect_type != "push" && redirect_type != "replace" {
        return None;
    }

    // Last element must be empty (trailing semicolon)
    if !parts[parts.len() - 1].is_empty() {
        return None;
    }

    // Second-to-last is the status code
    let status_str = parts[parts.len() - 2];
    let status_code: u16 = status_str.parse().ok()?;

    // Validate status code
    if !matches!(status_code, 301 | 302 | 303 | 307 | 308) {
        return None;
    }

    // URL is everything between type and status code (handles URLs with semicolons)
    let url = parts[2..parts.len() - 2].join(";");

    Some(RscRedirectInfo {
        url,
        redirect_type: redirect_type.to_string(),
        status_code,
    })
}

#[cfg(test)]
mod tests {
    use axum::http::header::{
        CACHE_CONTROL, CONTENT_LENGTH, CONTENT_SECURITY_POLICY, LOCATION, SET_COOKIE,
    };
    use uuid::Uuid;

    use super::*;

    #[test]
    fn collect_response_headers_preserves_multiple_set_cookie_values() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("first=1; Path=/"));
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("second=2; Path=/"));

        let proxied = collect_response_headers(&upstream_headers, false);
        let set_cookie_values: Vec<Vec<u8>> = proxied
            .iter()
            .filter(|(name, _)| *name == SET_COOKIE)
            .map(|(_, value)| value.as_bytes().to_vec())
            .collect();

        assert_eq!(
            set_cookie_values,
            vec![b"first=1; Path=/".to_vec(), b"second=2; Path=/".to_vec()]
        );
    }

    #[test]
    fn response_builder_preserves_multiple_set_cookie_values() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("first=1; Path=/"));
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("second=2; Path=/"));

        let response_headers = collect_response_headers(&upstream_headers, false);

        let mut builder = Response::builder().status(StatusCode::OK);
        for (name, value) in &response_headers {
            builder = builder.header(name.clone(), value.clone());
        }
        let response = builder.body(Body::empty()).expect("response builds");

        assert_eq!(response.headers().get_all(SET_COOKIE).iter().count(), 2);
    }

    #[test]
    fn collect_response_headers_preserves_mixed_headers_and_three_cookies() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("first=1; Path=/"));
        upstream_headers.append(CACHE_CONTROL, HeaderValue::from_static("no-store"));
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("second=2; Path=/"));
        upstream_headers.append(SET_COOKIE, HeaderValue::from_static("third=3; Path=/"));
        upstream_headers.insert("x-custom-header", HeaderValue::from_static("present"));

        let proxied = collect_response_headers(&upstream_headers, false);

        assert_eq!(
            proxied
                .iter()
                .filter(|(name, _)| *name == SET_COOKIE)
                .count(),
            3
        );
        assert!(
            proxied.iter().any(|(name, value)| *name == CACHE_CONTROL
                && value == HeaderValue::from_static("no-store"))
        );
        assert!(proxied.iter().any(|(name, value)| name == "x-custom-header"
            && value == HeaderValue::from_static("present")));
    }

    #[test]
    fn collect_response_headers_drops_content_length_for_html_only() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.insert(CONTENT_LENGTH, HeaderValue::from_static("123"));

        let html_headers = collect_response_headers(&upstream_headers, true);
        assert!(html_headers.iter().all(|(name, _)| *name != CONTENT_LENGTH));

        let non_html_headers = collect_response_headers(&upstream_headers, false);
        assert_eq!(non_html_headers.len(), 1);
        assert_eq!(non_html_headers[0].0, CONTENT_LENGTH);
    }

    #[test]
    fn collect_response_headers_strips_blocked_headers() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.insert(
            CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );

        let proxied = collect_response_headers(&upstream_headers, false);
        assert!(
            proxied
                .iter()
                .all(|(name, _)| *name != CONTENT_SECURITY_POLICY)
        );
    }

    fn host_headers(host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        headers
    }

    #[test]
    fn extract_target_from_host_accepts_port_subdomains() {
        let target = extract_target_from_host(&host_headers("4000.localhost:3009")).unwrap();
        assert_eq!(target.port, 4000);
        assert!(target.relay_host_id.is_none());

        let target = extract_target_from_host(&host_headers("4000.LOCALHOST.:3009")).unwrap();
        assert_eq!(target.port, 4000);

        let target = extract_target_from_host(&host_headers(
            "4000--01234567-89ab-cdef-0123-456789abcdef.localhost:3009",
        ))
        .unwrap();
        assert_eq!(target.port, 4000);
        assert!(target.relay_host_id.is_some());
    }

    #[test]
    fn extract_target_from_host_rejects_non_preview_hosts() {
        for host in [
            "127.0.0.1:3009",
            "localhost:3009",
            "4000.example.com:3009",
            "4000.evil.localhost:3009",
            "evil.4000.localhost:3009",
            "0.localhost:3009",
            "+4000.localhost:3009",
            "70000.localhost:3009",
            "4000--not-a-uuid.localhost:3009",
            "[::1]:3009",
        ] {
            assert!(
                extract_target_from_host(&host_headers(host)).is_none(),
                "{host} should be rejected"
            );
        }
    }

    #[test]
    fn reserved_preview_ports_include_backend_and_proxy() {
        assert!(is_reserved_preview_port(37277, 37277, 45009));
        assert!(is_reserved_preview_port(45009, 37277, 45009));
        assert!(is_reserved_preview_port(0, 37277, 45009));
        assert!(!is_reserved_preview_port(4000, 37277, 45009));
    }

    #[tokio::test]
    async fn proxy_subdomain_request_refuses_backend_and_proxy_ports() {
        let service = PreviewProxyService::new();
        let backend_addr: SocketAddr = "127.0.0.1:37277".parse().unwrap();
        for host in ["37277.localhost:45009", "45009.localhost:45009"] {
            let request = Request::builder()
                .uri("/")
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap();
            let response = proxy_subdomain_request(
                &service,
                backend_addr,
                45009,
                "'self' http://localhost:37277",
                request,
            )
            .await;
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{host}");
        }
    }

    #[test]
    fn collect_response_headers_keeps_nosniff() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        upstream_headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));

        let proxied = collect_response_headers(&upstream_headers, true);
        assert_eq!(proxied.len(), 1);
        assert_eq!(proxied[0].0, header::X_CONTENT_TYPE_OPTIONS);
    }

    #[test]
    fn frame_ancestors_header_formats_policy() {
        assert_eq!(
            frame_ancestors_header("'self' http://localhost:3000").unwrap(),
            "frame-ancestors 'self' http://localhost:3000"
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_rewrites_loopback_absolute_url() {
        let rewritten = rewrite_redirect_like_header_value(
            "http://localhost:4000/generate?from=auth#done",
            4000,
            3009,
            None,
        );

        assert_eq!(
            rewritten.as_deref(),
            Some("http://4000.localhost:3009/generate?from=auth#done")
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_keeps_relative_and_non_loopback_urls() {
        assert_eq!(
            rewrite_redirect_like_header_value("/generate", 4000, 3009, None),
            None
        );
        assert_eq!(
            rewrite_redirect_like_header_value("?from=auth", 4000, 3009, None),
            None
        );
        assert_eq!(
            rewrite_redirect_like_header_value("https://example.com/generate", 4000, 3009, None),
            None
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_rewrites_scheme_relative_loopback_url() {
        let rewritten =
            rewrite_redirect_like_header_value("//localhost:4000/generate", 4000, 3009, None);

        assert_eq!(
            rewritten.as_deref(),
            Some("http://4000.localhost:3009/generate")
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_rewrites_for_relay_host_subdomain() {
        let host_id = Uuid::parse_str("01234567-89ab-cdef-0123-456789abcdef").expect("valid UUID");
        let rewritten = rewrite_redirect_like_header_value(
            "http://localhost:4000/generate",
            4000,
            3009,
            Some(host_id),
        );

        assert_eq!(
            rewritten.as_deref(),
            Some("http://4000--01234567-89ab-cdef-0123-456789abcdef.localhost:3009/generate")
        );
    }

    #[test]
    fn rewrite_refresh_header_value_rewrites_embedded_url() {
        let rewritten = rewrite_refresh_header_value(
            "0; URL='http://localhost:4000/generate?from=auth'",
            4000,
            3009,
            None,
        );

        assert_eq!(
            rewritten.as_deref(),
            Some("0; url=http://4000.localhost:3009/generate?from=auth")
        );
    }

    #[test]
    fn rewrite_refresh_header_value_handles_trailing_comma_in_quoted_url() {
        let rewritten = rewrite_refresh_header_value(
            "0; URL=\"http://localhost:4000/?_refresh=7\",",
            4000,
            3009,
            None,
        );

        assert_eq!(
            rewritten.as_deref(),
            Some("0; url=http://4000.localhost:3009/?_refresh=7")
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_cleans_quoted_relative_url() {
        let rewritten = rewrite_redirect_like_header_value("\"/generate\",", 4000, 3009, None);

        assert_eq!(rewritten.as_deref(), Some("/generate"));
    }

    #[test]
    fn rewrite_redirect_like_header_value_cleans_and_rewrites_quoted_absolute_url() {
        let rewritten = rewrite_redirect_like_header_value(
            "\"http://localhost:4000/generate\",",
            4000,
            3009,
            None,
        );

        assert_eq!(
            rewritten.as_deref(),
            Some("http://4000.localhost:3009/generate")
        );
    }

    #[test]
    fn rewrite_redirect_like_header_value_skips_structured_values() {
        let rewritten = rewrite_redirect_like_header_value(
            "url=\"http://localhost:4000/generate\", mode=replace",
            4000,
            3009,
            None,
        );

        assert_eq!(rewritten, None);
    }

    #[test]
    fn rewrite_redirect_like_headers_rewrites_generic_redirect_headers_only() {
        let mut headers = vec![
            (
                LOCATION,
                HeaderValue::from_static("http://localhost:4000/generate"),
            ),
            (
                HeaderName::from_static("x-auth-redirect-url"),
                HeaderValue::from_static("http://localhost:4000/generate"),
            ),
            (
                HeaderName::from_static("refresh"),
                HeaderValue::from_static("0; url=http://localhost:4000/generate"),
            ),
            (
                HeaderName::from_static("x-custom-header"),
                HeaderValue::from_static("http://localhost:4000/keep"),
            ),
        ];

        rewrite_redirect_like_headers(&mut headers, 4000, Some(3009), None);

        assert_eq!(
            headers[0].1,
            HeaderValue::from_static("http://4000.localhost:3009/generate")
        );
        assert_eq!(
            headers[1].1,
            HeaderValue::from_static("http://4000.localhost:3009/generate")
        );
        assert_eq!(
            headers[2].1,
            HeaderValue::from_static("0; url=http://4000.localhost:3009/generate")
        );
        assert_eq!(
            headers[3].1,
            HeaderValue::from_static("http://localhost:4000/keep")
        );
    }

    #[test]
    fn rewrite_redirect_like_headers_rewrites_rewrite_headers_and_keeps_plain_url_headers() {
        let mut headers = vec![
            (
                HeaderName::from_static("x-router-rewrite"),
                HeaderValue::from_static("http://localhost:4000/generate"),
            ),
            (
                HeaderName::from_static("x-target-url"),
                HeaderValue::from_static("http://localhost:4000/generate"),
            ),
        ];

        rewrite_redirect_like_headers(&mut headers, 4000, Some(3009), None);

        assert_eq!(
            headers[0].1,
            HeaderValue::from_static("http://4000.localhost:3009/generate")
        );
        assert_eq!(
            headers[1].1,
            HeaderValue::from_static("http://localhost:4000/generate")
        );
    }

    #[test]
    fn is_redirect_like_header_name_matches_nextjs_redirect() {
        assert!(is_redirect_like_header_name("x-nextjs-redirect"));
        assert!(!is_redirect_like_header_name("x-nextjs-data"));
        assert!(!is_redirect_like_header_name("rsc"));
    }

    #[test]
    fn is_redirect_like_header_name_matches_action_redirect() {
        // x-action-redirect contains "redirect" so it matches,
        // but our interception logic specifically looks for x-nextjs-redirect
        assert!(is_redirect_like_header_name("x-action-redirect"));
    }

    #[test]
    fn rewrite_redirect_like_headers_rewrites_nextjs_redirect() {
        let mut headers = vec![(
            HeaderName::from_static("x-nextjs-redirect"),
            HeaderValue::from_static("http://localhost:4000/generate"),
        )];

        rewrite_redirect_like_headers(&mut headers, 4000, Some(3009), None);

        assert_eq!(
            headers[0].1,
            HeaderValue::from_static("http://4000.localhost:3009/generate")
        );
    }

    #[test]
    fn collect_response_headers_preserves_nextjs_redirect() {
        let mut upstream_headers = HeaderMap::new();
        upstream_headers.insert(
            HeaderName::from_static("x-nextjs-redirect"),
            HeaderValue::from_static("/generate"),
        );

        let proxied = collect_response_headers(&upstream_headers, false);
        assert_eq!(proxied.len(), 1);
        assert_eq!(proxied[0].0, "x-nextjs-redirect");
        assert_eq!(proxied[0].1, "/generate");
    }

    #[test]
    fn rewrite_redirect_like_headers_preserves_relative_nextjs_redirect() {
        let mut headers = vec![(
            HeaderName::from_static("x-nextjs-redirect"),
            HeaderValue::from_static("/generate"),
        )];

        rewrite_redirect_like_headers(&mut headers, 4000, Some(3009), None);

        // Relative URLs are NOT rewritten — only absolute loopback URLs are
        assert_eq!(headers[0].1, HeaderValue::from_static("/generate"));
    }

    #[test]
    fn test_detect_rsc_redirect_basic() {
        let body = b"0:\"$Sreact.suspense\"\n1:I[\"123\",[]]\"]\n3:E{\"digest\":\"NEXT_REDIRECT;replace;/generate;307;\",\"message\":\"NEXT_REDIRECT\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(
            result,
            Some(RscRedirectInfo {
                url: "/generate".to_string(),
                redirect_type: "replace".to_string(),
                status_code: 307,
            })
        );
    }

    #[test]
    fn test_detect_rsc_redirect_url_with_semicolons() {
        let body = b"{\"digest\":\"NEXT_REDIRECT;push;/path;with;semicolons;308;\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(
            result,
            Some(RscRedirectInfo {
                url: "/path;with;semicolons".to_string(),
                redirect_type: "push".to_string(),
                status_code: 308,
            })
        );
    }

    #[test]
    fn test_detect_rsc_redirect_false_positive_no_json_prefix() {
        let body = b"The error NEXT_REDIRECT; was logged";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(result, None);
    }

    #[test]
    fn test_detect_rsc_redirect_body_size_cap() {
        let mut body = vec![0u8; 1_048_577];
        let payload = b"{\"digest\":\"NEXT_REDIRECT;replace;/generate;307;\"}";
        body[..payload.len()].copy_from_slice(payload);
        let result = detect_rsc_redirect_in_body(&body);
        assert_eq!(result, None);
    }

    #[test]
    fn test_detect_rsc_redirect_invalid_type() {
        let body = b"{\"digest\":\"NEXT_REDIRECT;invalid;/url;307;\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(result, None);
    }

    #[test]
    fn test_detect_rsc_redirect_invalid_status_code() {
        let body = b"{\"digest\":\"NEXT_REDIRECT;replace;/url;999;\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(result, None);
    }

    #[test]
    fn test_detect_rsc_redirect_permanent_redirect() {
        let body = b"{\"digest\":\"NEXT_REDIRECT;replace;/permanent;301;\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(
            result,
            Some(RscRedirectInfo {
                url: "/permanent".to_string(),
                redirect_type: "replace".to_string(),
                status_code: 301,
            })
        );
    }

    #[test]
    fn test_detect_rsc_redirect_absolute_url() {
        let body = b"{\"digest\":\"NEXT_REDIRECT;push;https://example.com/callback;307;\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(
            result,
            Some(RscRedirectInfo {
                url: "https://example.com/callback".to_string(),
                redirect_type: "push".to_string(),
                status_code: 307,
            })
        );
    }

    #[test]
    fn test_detect_rsc_redirect_empty_body() {
        let result = detect_rsc_redirect_in_body(b"");
        assert_eq!(result, None);
    }

    #[test]
    fn test_detect_rsc_redirect_no_redirect_in_body() {
        let body = b"0:\"$Sreact.suspense\"\n1:I[\"456\",[]]\"]\n2:{\"name\":\"MyComponent\"}";
        let result = detect_rsc_redirect_in_body(body);
        assert_eq!(result, None);
    }
}
