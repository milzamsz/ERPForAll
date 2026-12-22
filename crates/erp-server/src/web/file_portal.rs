// SPDX-License-Identifier: MIT OR Apache-2.0
//! Capability-authenticated exchanges. Credentials travel in a header, never a request URL.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt;
use std::pin::Pin;
use tokio::io::AsyncRead;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FilePortal {
    Sign,
    Share,
    Survey,
}

impl FilePortal {
    async fn message(self, body: Body) -> HttpResult<PortalOperation> {
        let limit = match self {
            Self::Sign => 3 * 1024 * 1024,
            Self::Share => 256 * 1024,
            // Allow 512 KiB of files after base64 expansion plus the other answers.
            Self::Survey => 1024 * 1024,
        };
        let bytes = to_bytes(body, limit).await.map_err(|_| match self {
            Self::Survey => response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Survey response exceeds 1 MiB.",
            ),
            _ => bad("Document request too large."),
        })?;
        Ok(PortalOperation::Message(
            serde_json::from_slice(&bytes).map_err(|_| bad("Invalid JSON request."))?,
        ))
    }
}

pub enum PortalOperation {
    Message(serde_json::Value),
    Upload {
        name: String,
        stream: Pin<Box<dyn AsyncRead + Send>>,
        length: Option<u64>,
    },
}
pub enum PortalReply {
    Json(serde_json::Value),
    File {
        name: String,
        mimetype: String,
        bytes: Vec<u8>,
    },
}
pub trait DocumentPortal: Send + Sync {
    fn installed(&self, orm: &erp_orm::Orm, portal: FilePortal) -> bool;
    fn asset(&self, portal: FilePortal, script: bool) -> &'static str;
    fn call<'a>(
        &'a self,
        orm: &'a erp_orm::Orm,
        portal: FilePortal,
        token: &'a str,
        operation: PortalOperation,
    ) -> erp_orm::BoxFuture<'a, erp_fields::Result<PortalReply>>;
}

impl WebApp {
    pub fn with_document_portal(mut self, portal: Arc<dyn DocumentPortal>) -> Self {
        self.document_portal = Some(portal);
        self
    }

    pub(super) async fn file_portal(
        &self,
        portal: FilePortal,
        suffix: &str,
        parts: &axum::http::request::Parts,
        body: Body,
        auth: &Auth,
    ) -> HttpResult<Response> {
        let missing = || response(StatusCode::NOT_FOUND, "Link unavailable.");
        let api = self
            .document_portal
            .as_ref()
            .filter(|api| api.installed(auth.orm(), portal))
            .ok_or_else(missing)?;
        if parts.uri.query().is_some() {
            return Err(missing());
        }
        let mut reply = if parts.method == Method::GET && matches!(suffix, "" | "/client.js") {
            let script = suffix == "/client.js";
            let mut result = Response::new(Body::from(api.asset(portal, script)));
            if !script {
                prevent_indexing(result.headers_mut());
            }
            result.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static(if script {
                    "text/javascript; charset=utf-8"
                } else {
                    "text/html; charset=utf-8"
                }),
            );
            result.headers_mut().insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-src blob:; img-src 'self' data: blob:; frame-ancestors 'none'; form-action 'none'; base-uri 'none'"));
            result
        } else if parts.method == Method::POST && matches!(suffix, "/action" | "/upload") {
            let headers = &parts.headers;
            boundary::same_origin_fetch(
                one(headers, "sec-fetch-site")?,
                one(headers, "origin")?,
                self.config.origin(),
            )
            .map_err(|_| response(StatusCode::FORBIDDEN, "A same-origin request is required."))?;
            let token = one(headers, "authorization")?
                .and_then(|s| s.strip_prefix("Bearer "))
                .filter(|s| {
                    !s.is_empty()
                        && s.len() <= 160
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                })
                .ok_or_else(missing)?;
            let operation = if suffix == "/upload" && portal == FilePortal::Share {
                if one(headers, "content-type")? != Some("application/octet-stream") {
                    return Err(bad("Expected a binary file."));
                }
                let name = one(headers, "x-file-name")?
                    .filter(|s| s.len() <= 350)
                    .and_then(|s| URL_SAFE_NO_PAD.decode(s).ok())
                    .and_then(|v| String::from_utf8(v).ok())
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 255
                            && !s
                                .chars()
                                .any(|ch| ch.is_control() || matches!(ch, '/' | '\\'))
                    })
                    .ok_or_else(|| bad("Invalid file name."))?;
                let length = one(headers, "content-length")?
                    .map(str::parse::<u64>)
                    .transpose()
                    .map_err(|_| bad("Invalid content length."))?;
                if length.is_some_and(|n| n > 16 * 1024 * 1024) {
                    return Err(response(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "File exceeds 16 MiB.",
                    ));
                }
                let stream = tokio_util::io::StreamReader::new(
                    body.into_data_stream().map_err(std::io::Error::other),
                );
                PortalOperation::Upload {
                    name,
                    stream: Box::pin(stream),
                    length,
                }
            } else if suffix == "/action" {
                if one(headers, "content-type")? != Some("application/json") {
                    return Err(bad("Expected JSON."));
                }
                portal.message(body).await?
            } else {
                return Err(missing());
            };
            match api
                .call(auth.orm(), portal, token, operation)
                .await
                .map_err(|error| {
                    use erp_fields::ErrorKind;
                    match error.kind() {
                        ErrorKind::Validation | ErrorKind::UserError => response(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            "The file or submitted values are invalid for this request.",
                        ),
                        ErrorKind::Access | ErrorKind::AccessDenied | ErrorKind::Missing => {
                            missing()
                        }
                        _ => response(
                            StatusCode::SERVICE_UNAVAILABLE,
                            "The operation could not be completed. Try again.",
                        ),
                    }
                })? {
                PortalReply::Json(data) => (
                    [(header::CONTENT_TYPE, "application/json")],
                    data.to_string(),
                )
                    .into_response(),
                PortalReply::File {
                    name,
                    mimetype,
                    bytes,
                } => {
                    let mut result = Response::new(Body::from(bytes));
                    let headers = result.headers_mut();
                    let content_type =
                        if portal == FilePortal::Sign && mimetype == "application/pdf" {
                            "application/pdf"
                        } else {
                            "application/octet-stream"
                        };
                    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
                    let encoded: String = name
                        .as_bytes()
                        .iter()
                        .map(|b| {
                            if b.is_ascii_alphanumeric() {
                                char::from(*b).to_string()
                            } else {
                                format!("%{b:02X}")
                            }
                        })
                        .collect();
                    headers.insert(
                        header::CONTENT_DISPOSITION,
                        HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{encoded}"))
                            .map_err(|_| internal())?,
                    );
                    result
                }
            }
        } else {
            return Err(missing());
        };
        reply
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        reply.headers_mut().insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        reply.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn survey_action_accepts_encoded_files_with_a_bounded_json_body() {
        let data = base64::engine::general_purpose::STANDARD.encode(vec![0; 512 * 1024]);
        let mut request = serde_json::json!({
            "action": "submit",
            "answers": [{"question_id": 1, "value": {"name": "sample.pdf", "data": data}}]
        })
        .to_string();
        assert!(
            FilePortal::Share
                .message(Body::from(request.clone()))
                .await
                .is_err()
        );
        request.extend(std::iter::repeat_n(' ', 1024 * 1024 - request.len()));
        assert!(matches!(
            FilePortal::Survey
                .message(Body::from(request.clone()))
                .await,
            Ok(PortalOperation::Message(_))
        ));
        request.push(' ');
        assert!(matches!(
            FilePortal::Survey.message(Body::from(request)).await,
            Err(reply) if reply.status() == StatusCode::PAYLOAD_TOO_LARGE
        ));
    }
}
