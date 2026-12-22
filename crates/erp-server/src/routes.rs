// SPDX-License-Identifier: MIT OR Apache-2.0
//! `scripts/kg-build.py` reads this file as text (plain string literals, one table entry per
//! line) so `kg.py check-client-calls` can fail on a client URL literal that no route serves.
//! Keep the `ROUTES`, `LEGACY_EXACT` and `LEGACY_PREFIX` entries in the literal form below.
//!
//! The table is a tooling contract: `scripts/kg-build.py` reads this file, which is why its items are `pub`
//! and kept as plain literals.
//!
//! The table comes from the handlers in `web.rs`, not from alias targets: an alias whose
//! target has no handler (see [`KNOWN_UNSERVED_ALIAS_TARGETS`]) is not a served route.

/// How one table entry matches a canonical request path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteMatch {
    /// The path equals the text.
    Exact(&'static str),
    /// The path starts with the text.
    Prefix(&'static str),
    /// The path contains the text anywhere (the `/static/` asset branch).
    Segment(&'static str),
}

/// Authenticated record-thread change notifications over RFC 6455.
pub const THREAD_SOCKET: &str = "/erp/bus/websocket";
/// Site root, redirected to [`ERP`].
pub const ROOT: &str = "/";
/// Web client shell.
pub const ERP: &str = "/erp";
/// Prefix of action-addressed shell URLs.
pub const ACTION_PREFIX: &str = "/erp/action-";
/// Sign-in page and form post.
pub const LOGIN: &str = "/erp/login";
/// Starts an OpenID Connect authorization code request or explicit account link.
pub const EXTERNAL_LOGIN: &str = "/erp/login/external";
/// OpenID Connect authorization code callback.
pub const EXTERNAL_CALLBACK: &str = "/erp/login/external/callback";
/// Revoke the signed-in user's external identity and provider-issued sessions.
pub const EXTERNAL_REVOKE: &str = "/erp/session/external/revoke";
/// One UTC day of typed group, policy and protection changes.
pub const ACCESS_AUDIT: &str = "/erp/access/audit";
/// Settings administrator enables or disables the external provider.
pub const EXTERNAL_PROVIDER: &str = "/erp/session/external/provider";
/// Landing page of a signed-in user without web client access.
pub const LOGIN_SUCCESS: &str = "/erp/login_successful";
/// Sign-out.
pub const LOGOUT: &str = "/erp/session/logout";
/// Password exchanged for a device API key (`POST`, JSON); no browser session.
pub const SESSION_API_KEY: &str = "/erp/session/api-key";
/// Readiness probe, matched on the raw path.
pub const HEALTH_READY: &str = "/erp/health/ready";
/// Browser error report endpoint.
pub const CLIENT_ERROR: &str = "/erp/client-error";
/// Module lifecycle: install.
pub const MODULE_INSTALL: &str = "/erp/module/install";
/// Module lifecycle: upgrade.
pub const MODULE_UPGRADE: &str = "/erp/module/upgrade";
/// Module lifecycle: uninstall.
pub const MODULE_UNINSTALL: &str = "/erp/module/uninstall";
/// Session-only engine preview retaining the existing JSON-2 client URL.
pub const MODULE_UNINSTALL_PREVIEW: &str = "/erp/json/2/ir.module.module/erp_preview_uninstall";
/// Module lifecycle: force demo data.
pub const MODULE_FORCE_DEMO: &str = "/erp/module/force-demo";
/// Install metadata for the workspace or the active point-of-sale terminal.
pub const APP_MANIFEST: &str = "/erp/manifest.webmanifest";
/// Favicon probed by browsers.
pub const FAVICON: &str = "/favicon.ico";
/// Brand icon.
pub const BRAND_ICON_PATH: &str = "/erp/brand/icon.svg";
/// Brand logo.
pub const BRAND_LOGO_PATH: &str = "/erp/brand/logo.svg";
/// Brand logo for dark backgrounds.
pub const BRAND_LOGO_DARK_PATH: &str = "/erp/brand/logo-dark.svg";
/// Login stylesheet of the installed brand addon (404 when none ships one).
pub const BRAND_LOGIN_CSS_PATH: &str = "/erp/brand/login.css";
/// Prefix of published web client assets.
pub const ASSETS_PREFIX: &str = "/erp/assets/";
/// Prefix of the JSON-2 RPC surface.
pub const JSON2_PREFIX: &str = "/erp/json/2/";
/// Public campaign tracking and opt-out links.
pub const MAILING_PREFIX: &str = "/erp/mailing/";
/// Prefix of configured provider callback routes.
pub const CALLBACK_PREFIX: &str = "/erp/callback/";
/// Prefix of the authenticated attachment content route (`/erp/content/<id>`).
pub const CONTENT_PREFIX: &str = "/erp/content/";
/// Authenticated streaming attachment upload route (`POST`, multipart/form-data).
pub const ATTACHMENT_UPLOAD: &str = "/erp/attachments/upload";
/// Prefix of the printed reports (`/erp/report/<pdf|html>/<report>/<ids>`).
pub const REPORT_PREFIX: &str = "/erp/report/";
/// List data exchange (preview).
pub const IMPEX_PREVIEW: &str = "/erp/impex/preview";
/// List data exchange (test).
pub const IMPEX_TEST: &str = "/erp/impex/test";
/// List data exchange (import).
pub const IMPEX_IMPORT: &str = "/erp/impex/import";
/// List data exchange (template).
pub const IMPEX_TEMPLATE: &str = "/erp/impex/template";
/// List data exchange (export).
pub const IMPEX_EXPORT: &str = "/erp/impex/export";
/// The pivot view's spreadsheet download (`POST`).
pub const PIVOT_EXPORT: &str = "/erp/pivot/export";
/// A dynamic report's PDF or spreadsheet export (`POST`).
pub const REPORTING_EXPORT: &str = "/erp/reporting/export";
/// Interactive assistant availability for this user.
pub const ASSISTANT_STATUS: &str = "/erp/ai/assistant/status";
/// Fetch vendor model IDs for an authorized Settings editor.
pub const PROVIDER_MODELS: &str = "/erp/ai/provider/models";
/// Authenticated streamable HTTP endpoint for assistant tool discovery and invocation.
pub const MCP: &str = "/erp/mcp";
/// MCP protected resource metadata.
pub const MCP_RESOURCE: &str = "/.well-known/oauth-protected-resource/erp/mcp";
/// OAuth authorization server metadata.
pub const MCP_ISSUER: &str = "/.well-known/oauth-authorization-server";
/// Interactive consent for a pre-registered MCP client.
pub const MCP_AUTHORIZE: &str = "/erp/mcp/authorize";
/// Single-use MCP code exchange.
pub const MCP_TOKEN: &str = "/erp/mcp/token";
/// A single authenticated assistant text turn.
pub const ASSISTANT_TURN: &str = "/erp/ai/assistant/turn";
/// Describe, review or confirm a control in an assistant response.
pub const ASSISTANT_UI: &str = "/erp/ai/assistant/ui";
/// Continue a pending assistant operation using its original server-held arguments.
pub const ASSISTANT_RESUME: &str = "/erp/ai/assistant/resume";
/// Text that selects the addon static asset branch.
pub const STATIC_SEGMENT: &str = "/static/";

/// Every path the router serves, canonical form (after the legacy rewrite).
pub const ROUTES: &[RouteMatch] = &[
    RouteMatch::Exact("/"),
    RouteMatch::Exact("/erp"),
    RouteMatch::Prefix("/erp/action-"),
    RouteMatch::Exact("/erp/sign"),
    RouteMatch::Prefix("/erp/sign/"),
    RouteMatch::Exact("/erp/shared-file"),
    RouteMatch::Prefix("/erp/shared-file/"),
    RouteMatch::Exact("/erp/survey"),
    RouteMatch::Prefix("/erp/survey/"),
    RouteMatch::Exact("/erp/login"),
    RouteMatch::Exact("/erp/login/external"),
    RouteMatch::Exact("/erp/login/external/callback"),
    RouteMatch::Exact("/erp/session/external/revoke"),
    RouteMatch::Exact("/erp/session/external/provider"),
    RouteMatch::Exact(ACCESS_AUDIT),
    RouteMatch::Exact("/erp/login_successful"),
    RouteMatch::Exact("/erp/session/logout"),
    RouteMatch::Exact("/erp/session/api-key"),
    RouteMatch::Exact("/erp/health/ready"),
    RouteMatch::Exact("/erp/client-error"),
    RouteMatch::Exact("/erp/attachments/upload"),
    RouteMatch::Exact("/erp/impex/preview"),
    RouteMatch::Exact("/erp/impex/test"),
    RouteMatch::Exact("/erp/impex/import"),
    RouteMatch::Exact("/erp/impex/template"),
    RouteMatch::Exact("/erp/impex/export"),
    RouteMatch::Exact("/erp/pivot/export"),
    RouteMatch::Exact("/erp/reporting/export"),
    RouteMatch::Exact("/erp/bus/websocket"),
    RouteMatch::Exact("/erp/ai/assistant/status"),
    RouteMatch::Exact("/erp/ai/provider/models"),
    RouteMatch::Exact("/erp/mcp"),
    RouteMatch::Exact(MCP_RESOURCE),
    RouteMatch::Exact(MCP_ISSUER),
    RouteMatch::Exact(MCP_AUTHORIZE),
    RouteMatch::Exact(MCP_TOKEN),
    RouteMatch::Exact("/erp/ai/assistant/turn"),
    RouteMatch::Exact(ASSISTANT_UI),
    RouteMatch::Exact("/erp/ai/assistant/resume"),
    RouteMatch::Exact("/erp/module/install"),
    RouteMatch::Exact("/erp/module/upgrade"),
    RouteMatch::Exact("/erp/module/uninstall"),
    RouteMatch::Exact("/erp/module/force-demo"),
    RouteMatch::Exact("/erp/manifest.webmanifest"),
    RouteMatch::Exact("/erp/service-worker.js"),
    RouteMatch::Exact("/erp/app-icon-192.png"),
    RouteMatch::Exact("/erp/app-icon-512.png"),
    RouteMatch::Exact("/favicon.ico"),
    RouteMatch::Exact("/erp/brand/icon.svg"),
    RouteMatch::Exact("/erp/brand/logo.svg"),
    RouteMatch::Exact("/erp/brand/logo-dark.svg"),
    RouteMatch::Exact("/erp/brand/login.css"),
    RouteMatch::Prefix("/erp/assets/"),
    RouteMatch::Prefix("/erp/json/2/"),
    RouteMatch::Prefix("/erp/callback/"),
    RouteMatch::Prefix("/erp/mailing/"),
    RouteMatch::Prefix("/erp/content/"),
    RouteMatch::Prefix("/erp/report/"),
    RouteMatch::Segment("/static/"),
];

/// Legacy paths rewritten when the whole path equals the left side: `(legacy, native)`.
pub const LEGACY_EXACT: &[(&str, &str)] = &[
    ("/odoo", "/erp"),
    ("/web", "/erp"),
    ("/web/login", "/erp/login"),
    ("/web/login_successful", "/erp/login_successful"),
    ("/web/session/logout", "/erp/session/logout"),
    ("/web/module/install", "/erp/module/install"),
];

/// Legacy prefixes rewritten keeping the suffix: `(legacy prefix, native prefix)`.
pub const LEGACY_PREFIX: &[(&str, &str)] = &[
    ("/odoo/action-", "/erp/action-"),
    ("/web/assets/", "/erp/assets/"),
    ("/web/content/", "/erp/content/"),
    ("/report/", "/erp/report/"),
    ("/json/2/", "/erp/json/2/"),
    ("/web/dataset/call_kw", "/erp/dataset/call_kw"),
];

/// Alias targets that no handler serves today. A test pins this list so it cannot grow silently.
pub const KNOWN_UNSERVED_ALIAS_TARGETS: &[&str] = &["/erp/dataset/call_kw"];

/// Whether `canonical` is a page of the web client shell: `/erp`, or a short address `/erp/<name>-<number>` with at
/// most one more segment (`addressUrl` in `addons/web/static/src/client/route.ts`; `/erp/action-<number>` is one too).
/// Only the shape is read here: `RedirectPolicy::shell` admits or refuses the address. No fixed route has this shape
/// (a test below checks the table), so the shell never takes another handler's path.
#[must_use]
pub fn page(canonical: &str) -> bool {
    let Some(rest) = canonical.strip_prefix("/erp/") else {
        return canonical == ERP;
    };
    let mut segments = rest.split('/');
    let first = segments.next().unwrap_or_default();
    let _page = segments.next();
    segments.next().is_none()
        && first.rsplit_once('-').is_some_and(|(name, id)| {
            !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && name.split('-').all(|run| {
                    !run.is_empty()
                        && run
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
                })
        })
}

/// Whether a canonical path (already through the legacy rewrite) is served by some route.
#[must_use]
pub fn served(canonical: &str) -> bool {
    page(canonical)
        || ROUTES.iter().any(|route| match *route {
            RouteMatch::Exact(text) => canonical == text,
            RouteMatch::Prefix(text) => canonical.starts_with(text),
            RouteMatch::Segment(text) => canonical.contains(text),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMED: &[&str] = &[
        ROOT,
        ERP,
        LOGIN,
        EXTERNAL_LOGIN,
        EXTERNAL_CALLBACK,
        EXTERNAL_REVOKE,
        EXTERNAL_PROVIDER,
        LOGIN_SUCCESS,
        LOGOUT,
        SESSION_API_KEY,
        HEALTH_READY,
        CLIENT_ERROR,
        ATTACHMENT_UPLOAD,
        IMPEX_PREVIEW,
        IMPEX_TEST,
        IMPEX_IMPORT,
        IMPEX_TEMPLATE,
        IMPEX_EXPORT,
        PIVOT_EXPORT,
        REPORTING_EXPORT,
        ASSISTANT_STATUS,
        PROVIDER_MODELS,
        MCP,
        MCP_RESOURCE,
        MCP_ISSUER,
        MCP_AUTHORIZE,
        MCP_TOKEN,
        ASSISTANT_TURN,
        ASSISTANT_UI,
        MODULE_INSTALL,
        MODULE_UPGRADE,
        MODULE_UNINSTALL,
        MODULE_FORCE_DEMO,
        FAVICON,
        BRAND_ICON_PATH,
        BRAND_LOGO_PATH,
        BRAND_LOGO_DARK_PATH,
        BRAND_LOGIN_CSS_PATH,
    ];

    #[test]
    fn a_short_address_is_a_page_and_no_fixed_route_looks_like_one() {
        for path in [
            "/erp",
            "/erp/action-7",
            "/erp/contacts-26",
            "/erp/contacts-26/kanban",
            "/erp/contacts-26/azure-interior-44",
            "/erp/sale-orders-2024-9/new",
        ] {
            assert!(page(path), "{path}");
        }
        for path in [
            "/erp/",
            "/erp/26",
            "/erp/contacts",
            "/erp/Contacts-26",
            "/erp/contacts--26",
            "/erp/contacts-26/a/b",
            "/erpx/contacts-26",
        ] {
            assert!(!page(path), "{path}");
        }
        for route in ROUTES {
            match *route {
                RouteMatch::Exact(text) if text != ERP => assert!(!page(text), "{text}"),
                RouteMatch::Prefix(text) if text != ACTION_PREFIX => {
                    assert!(!page(text), "{text}");
                    assert!(!page(&format!("{text}sample")), "{text}");
                }
                _ => {}
            }
        }
    }

    #[test]
    fn every_exact_entry_is_served() {
        for route in ROUTES {
            if let RouteMatch::Exact(text) = route {
                assert!(served(text), "{text}");
            }
        }
    }

    #[test]
    fn samples_under_prefix_and_segment_are_served() {
        for route in ROUTES {
            match route {
                RouteMatch::Prefix(text) => assert!(served(&format!("{text}sample")), "{text}"),
                RouteMatch::Segment(text) => {
                    assert!(served(&format!("/erp/x{text}y.png")), "{text}");
                }
                RouteMatch::Exact(_) => {}
            }
        }
    }

    #[test]
    fn named_consts_are_in_the_table() {
        for text in NAMED {
            assert!(ROUTES.contains(&RouteMatch::Exact(text)), "{text}");
        }
        for (text, wanted) in [
            (ACTION_PREFIX, "prefix"),
            (ASSETS_PREFIX, "prefix"),
            (JSON2_PREFIX, "prefix"),
            (CONTENT_PREFIX, "prefix"),
            (REPORT_PREFIX, "prefix"),
            (STATIC_SEGMENT, "segment"),
        ] {
            let found = ROUTES.iter().any(|route| match (route, wanted) {
                (RouteMatch::Prefix(t), "prefix") | (RouteMatch::Segment(t), "segment") => {
                    *t == text
                }
                _ => false,
            });
            assert!(found, "{text}");
        }
    }

    #[test]
    fn alias_targets_are_served_or_known_unserved() {
        let mut unserved: Vec<String> = Vec::new();
        for (_, native) in LEGACY_EXACT {
            if !served(native) {
                unserved.push((*native).to_owned());
            }
        }
        for (_, native) in LEGACY_PREFIX {
            if !served(&format!("{native}sample")) && !served(native) {
                unserved.push((*native).to_owned());
            }
        }
        assert_eq!(unserved, KNOWN_UNSERVED_ALIAS_TARGETS);
    }

    #[test]
    fn unrouted_paths_are_not_served() {
        for path in ["/web/nope/3", "/erp/dataset/call_kw", "/erp/nope", "/erp/"] {
            assert!(!served(path), "{path}");
        }
    }
}
