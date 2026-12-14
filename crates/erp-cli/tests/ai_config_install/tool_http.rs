// SPDX-License-Identifier: MIT OR Apache-2.0
use super::native_http as http;
use super::retail::Retail;
use super::*;
use erp_security::auth::{Auth, AuthConfig, HashPool};
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub(super) fn tool(id: &str, name: &str, args: Value) -> Value {
    json!({"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}}]})
}

pub(super) fn tool_result(request: &Value, id: &str) -> Value {
    let message = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["role"] == "tool" && message["tool_call_id"] == id)
        .unwrap();
    let content: Value = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(content["is_error"], false, "{content}");
    content["data"]["value"].clone()
}

pub(super) fn ask(
    port: u16,
    database: &str,
    company: i64,
    group: &str,
    message: &str,
    session_id: Option<i64>,
) -> http::Reply {
    submit(port, database, company, group, message, session_id, &[])
}

fn submit(
    port: u16,
    database: &str,
    company: i64,
    group: &str,
    message: &str,
    session_id: Option<i64>,
    actions: &[&str],
) -> http::Reply {
    let login = http::request(port, "GET", "/erp/login", &[], "");
    let prefs = http::cookie(&login, "prefs");
    let csrf = http::embedded(&login, "erp-login")["csrf"]
        .as_str()
        .unwrap()
        .to_owned();
    let form = format!(
        "db={database}&login=catalog-{group}&password=fixture-{group}-password&csrf_token={csrf}"
    );
    let logged = http::request(
        port,
        "POST",
        "/erp/login",
        &[
            ("content-type", "application/x-www-form-urlencoded"),
            ("cookie", &prefs),
        ],
        &form,
    );
    assert_eq!(logged.status, 303, "{}", logged.body);
    let cookies = format!("{prefs}; {}", http::cookie(&logged, "session_id"));
    let headers = [
        ("cookie", cookies.as_str()),
        ("x-csrf-token", csrf.as_str()),
        ("origin", &format!("http://127.0.0.1:{port}")),
        ("sec-fetch-site", "same-origin"),
        ("content-type", "application/json"),
    ];
    let request = if session_id.is_some() {
        "1d6f923c-96dd-4c80-acaf-b57513271975"
    } else if group == "sales_team" {
        "a38d9641-0a59-48f1-9048-4283c4a3c882"
    } else {
        "e7ce3765-f730-48a0-b75e-6a811fc0c9d0"
    };
    let mut body = json!({
        "company_id": company,
        "request_id": request,
        "session_id": session_id,
        "message": message
    });
    if !actions.is_empty() {
        body["screen_actions"] = json!(actions);
    }
    http::request(
        port,
        "POST",
        "/erp/ai/assistant/turn",
        &headers,
        &body.to_string(),
    )
}

pub(super) async fn configure(retail: &Retail, endpoint: &str) {
    let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
    tx.execute(
        "UPDATE ai_provider SET active=true,base_url=$1 WHERE name='local'",
        &[&endpoint],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO ai_budget(name,company_id,provider_id,model,period,token_limit,cost_limit,input_rate,output_rate)
         SELECT 'Company',$1,id,'local-model','day',100000,100000,1000,2000 FROM ai_provider WHERE name='local'",
        &[&retail.company],
    ).await.unwrap();
    tx.commit().await.unwrap();
}

pub(super) async fn serve(
    db: &TestDb,
    retail: &Retail,
    endpoint: &str,
) -> (
    u16,
    tempfile::TempDir,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    assert!(
        retail
            .orm
            .check_audit_store()
            .await
            .unwrap()
            .allows_writes()
    );
    let auth = Arc::new(
        Auth::new(retail.orm.clone(), AuthConfig::DEFAULT, HashPool::global())
            .await
            .unwrap(),
    );
    let listen = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listen.local_addr().unwrap().port();
    let dir = tempfile::tempdir().unwrap();
    let config = http::config(dir.path(), db, port, "test-role", dir.path());
    let cfg = Arc::new(erp_server::config::ServerConfig::load(&config).unwrap());
    http::private(&dir.path().join("fixture-key"), "synthetic-only");
    let table = format!("[provider.local]\nkey_file='fixture-key'\nbase_url='{endpoint}'");
    let credentials =
        erp_addon_ai_base::config::Credentials::load(Some(&table.parse().unwrap()), dir.path())
            .unwrap();
    let rpc = erp_rpc::RpcService::new(
        retail.orm.clone(),
        super::aggregate_turn::Host,
        erp_rpc::RpcConfig::builder()
            .read_audit_policy(erp_rpc::ReadAuditPolicy::all_users())
            .build()
            .unwrap(),
    )
    .attempt_gate(erp_cli::approval_rpc::ApprovalGate);
    let app = Arc::new(
        erp_server::web::WebApp::new(cfg, auth)
            .unwrap()
            .with_rpc(Arc::new(rpc))
            .with_assistant(Arc::new(erp_cli::assistant_turn::TextAssistant::new(
                credentials,
            ))),
    );
    app.set_login_available(true);
    let serving = tokio::spawn(app.serve(listen));

    (port, dir, serving)
}

#[test]
fn browser_screen_action_is_a_metered_proposal_not_an_operation() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = super::retail::install(&db).await;
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
        configure(&retail, &endpoint).await;
        let (port, _dir, serving) = serve(&db, &retail, &endpoint).await;
        let database = db.name().to_owned();
        let company = retail.company;
        let browser = tokio::task::spawn_blocking(move || {
            submit(
                port,
                &database,
                company,
                "sales_team",
                "Switch to a pivot",
                None,
                &["view_graph", "view_pivot"],
            )
        });
        let reply = tool(
            "proposal",
            "suggest_screen_action",
            json!({"action":"view_pivot"}),
        );
        let (request, response) = tokio::join!(
            super::history_turn::exchange(&provider, reply, "tool_calls"),
            browser
        );
        let response = response.unwrap();
        assert_eq!(response.status, 200, "{}", response.body);
        let schema = &request["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["function"]["name"] == "suggest_screen_action")
            .unwrap()["function"]["parameters"];
        assert_eq!(
            schema["properties"]["action"]["enum"],
            json!(["view_graph", "view_pivot"])
        );
        let result: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(result["screen_action"], "view_pivot");
        assert_eq!(result["usage"]["round_trips"], 1);
        assert_eq!(result["usage"]["tool_calls"], 1);
        assert!(result.get("operations").is_none());
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}
