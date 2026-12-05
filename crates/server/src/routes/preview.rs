use axum::{
    Router,
    extract::{Path, Request, State, ws::rejection::WebSocketUpgradeRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::any,
};
use deployment::Deployment;
use ws_bridge::{bridge_axum_ws, connect_upstream_ws};

use crate::{
    DeploymentImpl,
    middleware::{
        is_paired_peer_request, origin::preview_frame_ancestors, signed_ws::SignedWsUpgrade,
    },
};

/// `/api/preview/{target_port}` serves a dev server on this machine to a paired
/// device: that device's preview proxy reaches it through `/api/host/{id}/...`
/// and the relay or WebRTC. It is not for this machine's own browser, which
/// uses the isolated preview proxy origin instead.
pub(super) fn api_router() -> Router<DeploymentImpl> {
    Router::new()
        .route("/preview/{target_port}", any(proxy_preview_request_no_tail))
        .route("/preview/{target_port}/{*tail}", any(proxy_preview_request))
}

pub fn subdomain_router(deployment: DeploymentImpl) -> Router {
    Router::new()
        .fallback(subdomain_proxy_request)
        .with_state(deployment)
}

/// Refuses requests that do not come from a paired device, and preview
/// targets that are Vibe Kanban's own server or preview proxy.
///
/// This route answers on the main server's origin. A page this machine's
/// browser loaded from it would run as that origin, with full access to the
/// local API, so the browser must not be able to load anything through it.
/// Relayed previews (`/api/host/{id}/preview/{port}`) land here on the remote
/// host, so this is where their target port is checked.
#[allow(clippy::result_large_err)]
fn check_preview_request(
    deployment: &DeploymentImpl,
    target_port: u16,
    request: &Request,
) -> Result<(), Response> {
    if !is_paired_peer_request(request) {
        return Err((
            StatusCode::FORBIDDEN,
            "This route only serves previews to paired devices",
        )
            .into_response());
    }

    let client_info = deployment.client_info();
    let backend_port = client_info.get_server_addr().map(|addr| addr.port());
    let proxy_port = client_info.get_preview_proxy_port();
    let (Some(backend_port), Some(proxy_port)) = (backend_port, proxy_port) else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Local server address is not available",
        )
            .into_response());
    };

    if preview_proxy::is_reserved_preview_port(target_port, backend_port, proxy_port) {
        return Err((
            StatusCode::FORBIDDEN,
            "Previewing Vibe Kanban's own ports is not allowed",
        )
            .into_response());
    }
    Ok(())
}

async fn proxy_preview_request_no_tail(
    State(deployment): State<DeploymentImpl>,
    Path(target_port): Path<u16>,
    ws_upgrade: Result<SignedWsUpgrade, WebSocketUpgradeRejection>,
    request: Request,
) -> Response {
    if let Err(response) = check_preview_request(&deployment, target_port, &request) {
        return response;
    }
    match ws_upgrade {
        Ok(ws) => forward_preview_ws(ws, target_port, String::new(), request).await,
        Err(rejection) => {
            preview_proxy::api::proxy_api_request(
                deployment.preview_proxy(),
                target_port,
                String::new(),
                Err(rejection),
                request,
            )
            .await
        }
    }
}

async fn proxy_preview_request(
    State(deployment): State<DeploymentImpl>,
    Path((target_port, tail)): Path<(u16, String)>,
    ws_upgrade: Result<SignedWsUpgrade, WebSocketUpgradeRejection>,
    request: Request,
) -> Response {
    if let Err(response) = check_preview_request(&deployment, target_port, &request) {
        return response;
    }
    match ws_upgrade {
        Ok(ws) => forward_preview_ws(ws, target_port, tail, request).await,
        Err(rejection) => {
            preview_proxy::api::proxy_api_request(
                deployment.preview_proxy(),
                target_port,
                tail,
                Err(rejection),
                request,
            )
            .await
        }
    }
}

async fn forward_preview_ws(
    ws: SignedWsUpgrade,
    target_port: u16,
    tail: String,
    request: Request,
) -> Response {
    let query = request.uri().query().unwrap_or_default();
    let normalized = tail.trim_start_matches('/');
    let ws_url = if normalized.is_empty() {
        format!("ws://localhost:{target_port}/?{query}")
    } else if query.is_empty() {
        format!("ws://localhost:{target_port}/{normalized}")
    } else {
        format!("ws://localhost:{target_port}/{normalized}?{query}")
    };

    let protocols = request
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);

    let (upstream_ws, selected_protocol) =
        match connect_upstream_ws(ws_url, protocols.as_deref()).await {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(?error, "Failed to connect preview upstream WebSocket");
                return (StatusCode::BAD_GATEWAY, "Preview WebSocket unavailable").into_response();
            }
        };

    let ws = if let Some(protocol) = selected_protocol {
        ws.protocols([protocol])
    } else {
        ws
    };

    ws.on_upgrade(move |client| async move {
        if let Err(error) = bridge_axum_ws(client, upstream_ws).await {
            tracing::debug!(?error, "Preview WS bridge closed with error");
        }
    })
    .into_response()
}

async fn subdomain_proxy_request(
    State(deployment): State<DeploymentImpl>,
    request: Request,
) -> Response {
    let Some(server_addr) = deployment.client_info().get_server_addr() else {
        return (
            StatusCode::BAD_REQUEST,
            "Local server address is not available",
        )
            .into_response();
    };

    let Some(proxy_port) = deployment.client_info().get_preview_proxy_port() else {
        return (
            StatusCode::BAD_REQUEST,
            "Preview proxy port is not available",
        )
            .into_response();
    };

    let frame_ancestors = preview_frame_ancestors(server_addr.port());
    preview_proxy::proxy_subdomain_request(
        deployment.preview_proxy(),
        server_addr,
        proxy_port,
        &frame_ancestors,
        request,
    )
    .await
}
