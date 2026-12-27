// SPDX-License-Identifier: MIT OR Apache-2.0
//! Capability URLs for campaign metrics, short redirects and recipient-initiated opt-out.
use super::*;
use erp_orm::{BoxFuture, Orm};

/// Each path recognizes only its own type of capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MailingEvent {
    /// Follow a saved short link.
    Link,
    /// Follow the link in a campaign delivery.
    Click,
    /// Load the campaign's tracking pixel.
    Open,
    /// Withdraw this recipient's consent to this list.
    Unsubscribe,
}

/// Installed business addons resolve opaque capabilities; the HTTP layer supplies no record IDs.
pub trait MailingPortal: Send + Sync {
    /// Handle one event. Only a tracked click or short link can return a redirect URL.
    fn apply<'a>(
        &'a self,
        orm: &'a Orm,
        event: MailingEvent,
        token: &'a str,
    ) -> BoxFuture<'a, erp_fields::Result<Option<String>>>;
}

impl WebApp {
    /// Link optional marketing endpoints to the current database's registry.
    pub fn with_mailing_portal(mut self, portal: Arc<dyn MailingPortal>) -> Self {
        self.mailing_portal = Some(portal);
        self
    }

    pub(super) async fn mailing(
        &self,
        rest: &str,
        parts: &axum::http::request::Parts,
        auth: &Auth,
    ) -> HttpResult<Response> {
        let missing = || response(StatusCode::NOT_FOUND, "Mailing link unavailable.");
        let Some((action, token)) = rest.split_once('/') else {
            return Err(missing());
        };
        if token.len() != 32
            || !token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(missing());
        }
        let event = match action {
            "l" => MailingEvent::Link,
            "c" => MailingEvent::Click,
            "o" => MailingEvent::Open,
            "u" => MailingEvent::Unsubscribe,
            _ => return Err(missing()),
        };
        let orm = auth.orm();
        if !orm.registry().contains(if event == MailingEvent::Link {
            "link.tracker"
        } else {
            "mailing.trace"
        }) {
            return Err(missing());
        }
        let api = self.mailing_portal.as_ref().ok_or_else(missing)?;
        let confirmation = event == MailingEvent::Unsubscribe && parts.method == Method::GET;
        let mut reply = if confirmation {
            // A link preview or email security fetch cannot perform a withdrawal.
            ([(header::CONTENT_TYPE,"text/html; charset=utf-8")], "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>Unsubscribe</title><main><h1>Unsubscribe</h1><form method=post><button>Unsubscribe from this mailing list</button></form></main></html>").into_response()
        } else {
            let method = if event == MailingEvent::Unsubscribe {
                Method::POST
            } else {
                Method::GET
            };
            if parts.method != method {
                return Err(response(
                    StatusCode::METHOD_NOT_ALLOWED,
                    "Method unavailable.",
                ));
            }
            if event == MailingEvent::Unsubscribe
                && one(&parts.headers, "origin")?
                    .is_some_and(|origin| origin != self.config.origin())
            {
                return Err(response(
                    StatusCode::FORBIDDEN,
                    "Cross-origin form refused.",
                ));
            }
            let result = api
                .apply(orm, event, token)
                .await
                .map_err(|e| match e.kind() {
                    erp_fields::ErrorKind::Missing
                    | erp_fields::ErrorKind::Access
                    | erp_fields::ErrorKind::Validation => missing(),
                    _ => response(StatusCode::SERVICE_UNAVAILABLE, "Try again later."),
                })?;
            match event {
                MailingEvent::Link | MailingEvent::Click => {
                    let url = result.ok_or_else(missing)?;
                    let parsed = url::Url::parse(&url).map_err(|_| missing())?;
                    if !matches!(parsed.scheme(), "https" | "http")
                        || parsed.host_str().is_none()
                        || !parsed.username().is_empty()
                        || parsed.password().is_some()
                    {
                        return Err(missing());
                    }
                    let mut r = Response::new(Body::empty());
                    *r.status_mut() = StatusCode::FOUND;
                    r.headers_mut().insert(
                        header::LOCATION,
                        HeaderValue::from_str(parsed.as_str()).map_err(|_| missing())?,
                    );
                    r
                }
                MailingEvent::Unsubscribe => {
                    response(StatusCode::OK, "Your mailing preference has been recorded.")
                }
                MailingEvent::Open => {
                    const PIXEL:&[u8]=b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
                    ([(header::CONTENT_TYPE, "image/gif")], PIXEL).into_response()
                }
            }
        };
        reply
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        // The confirmation page hosts a form, so it keeps `same-origin`: see `PageClass`.
        if !confirmation {
            reply.headers_mut().insert(
                header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            );
        }
        reply.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(
                "default-src 'none'; form-action 'self'; frame-ancestors 'none'",
            ),
        );
        Ok(reply)
    }
}
