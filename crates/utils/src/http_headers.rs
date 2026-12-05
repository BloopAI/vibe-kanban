use axum::http::{HeaderMap, HeaderValue, header};

pub fn is_hop_by_hop_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("connection")
        || name.eq_ignore_ascii_case("keep-alive")
        || name.eq_ignore_ascii_case("proxy-authenticate")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("te")
        || name.eq_ignore_ascii_case("trailer")
        || name.eq_ignore_ascii_case("transfer-encoding")
        || name.eq_ignore_ascii_case("upgrade")
}

/// CSP for proxied content served on the main server's origin. `sandbox`
/// gives a document loaded from the response an opaque origin and blocks its
/// scripts, so it cannot call the local API as the main origin.
pub const UNTRUSTED_CONTENT_CSP: &str = "sandbox; default-src 'none'";

/// Make a proxied response inert if a browser loads it as a document on the
/// main server's origin (for example a preview dev server's HTML relayed
/// through `/api/preview` or `/api/host/{id}/...`). Replaces any CSP the
/// upstream sent. `fetch()` callers are unaffected, and the preview proxy
/// replaces the CSP before content reaches the isolated preview iframe.
///
/// No `X-Content-Type-Options` is added: the preview proxy keeps that header
/// from upstream, so adding it here would change how relayed previews load,
/// and the CSP applies to a document however its type was determined.
pub fn set_untrusted_content_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(UNTRUSTED_CONTENT_CSP),
    );
    headers.remove(header::CONTENT_SECURITY_POLICY_REPORT_ONLY);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_content_headers_replace_upstream_csp() {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("script-src *"),
        );
        headers.append(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("default-src *"),
        );
        headers.insert(
            header::CONTENT_SECURITY_POLICY_REPORT_ONLY,
            HeaderValue::from_static("default-src 'none'"),
        );
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html"));

        set_untrusted_content_headers(&mut headers);

        let csp: Vec<_> = headers
            .get_all(header::CONTENT_SECURITY_POLICY)
            .iter()
            .collect();
        assert_eq!(csp, [UNTRUSTED_CONTENT_CSP]);
        assert!(!headers.contains_key(header::CONTENT_SECURITY_POLICY_REPORT_ONLY));
        assert!(!headers.contains_key(header::X_CONTENT_TYPE_OPTIONS));
        assert_eq!(headers[header::CONTENT_TYPE], "text/html");
    }
}
