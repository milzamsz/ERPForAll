// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the same unlocked browser session through the shell and JSON-2 transports.
use super::{Auth, PayrollRpcHost, SessionSecret};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use erp_server::{config::ServerConfig, web::WebApp};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};
use tower::ServiceExt;

pub(super) async fn check(auth: &Arc<Auth>, secret: &SessionSecret, slip: i64) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let proxy = "ab".repeat(32);
    for (name, value) in [
        ("runtime", "postgres://runtime:dummy@127.0.0.1/test"),
        ("owner", "postgres://owner:dummy@127.0.0.1/test"),
        ("proxy", proxy.as_str()),
        ("field-keys", super::super::SEALED_TEST_KEYS),
    ] {
        let file = root.join(name);
        fs::write(&file, value).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
    }
    fs::write(root.join("server.toml"), "database='test'\ndatabase_url_file='runtime'\nowner_database_url_file='owner'\nbind='127.0.0.1:0'\npublic_origin='https://erp.example.test'\nproxy_mode='authenticated'\ntrusted_proxies=['127.0.0.1']\nproxy_token_file='proxy'\nfield_key_file='field-keys'\naddons_path=['addons']\nassets_manifest='manifest.json'\n").unwrap();
    let empty_sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let mut assets = Vec::new();
    for (ext, mime) in [
        ("js", "text/javascript; charset=utf-8"),
        ("css", "text/css; charset=utf-8"),
    ] {
        let path = format!("client.{empty_sha}.{ext}");
        fs::write(root.join(&path), []).unwrap();
        assets.push(json!({"name":format!("client.{ext}"),"path":path,"sha256":empty_sha,"content_type":mime}));
    }
    fs::write(
        root.join("manifest.json"),
        json!({"schema":1,"assets":assets}).to_string(),
    )
    .unwrap();
    let config = Arc::new(ServerConfig::load(&root.join("server.toml")).unwrap());
    let rpc = erp_rpc::RpcService::new(
        auth.orm().clone(),
        PayrollRpcHost,
        erp_rpc::RpcConfig::default(),
    );
    let app = Arc::new(
        WebApp::new(config, Arc::clone(auth))
            .unwrap()
            .with_rpc(Arc::new(rpc)),
    );
    app.set_login_available(true);
    let router = app.router("127.0.0.1".parse().unwrap());
    let prefs = auth.browser_tokens().await.unwrap().issue().unwrap();
    let cookie = format!(
        "session_id=test.{}; prefs={prefs}",
        secret.to_cookie().as_str()
    );
    let request = |method, path| {
        Request::builder()
            .method(method)
            .uri(path)
            .header("x-erp-proxy-token", &proxy)
            .header("cookie", &cookie)
            .header("sec-fetch-site", "same-origin")
            .header("origin", "https://erp.example.test")
    };
    let shell = router
        .clone()
        .oneshot(request("GET", "/erp").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(shell.status(), StatusCode::OK);
    let html = to_bytes(shell.into_body(), 1_000_000).await.unwrap();
    assert!(
        std::str::from_utf8(&html)
            .unwrap()
            .contains("id=\"erp-bootstrap\"")
    );
    let read = request("POST", "/erp/json/2/hr.payslip/read")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({"ids":[slip],"fields":["id","net_amount"]}).to_string(),
        ))
        .unwrap();
    let result = router.oneshot(read).await.unwrap();
    assert_eq!(result.status(), StatusCode::OK);
    let rows: Value =
        serde_json::from_slice(&to_bytes(result.into_body(), 65536).await.unwrap()).unwrap();
    assert_eq!(rows[0]["id"], slip);
    assert!(rows[0]["net_amount"].is_number());
}
