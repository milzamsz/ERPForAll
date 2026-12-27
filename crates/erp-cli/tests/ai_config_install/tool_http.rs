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
    post(port, database, group, "/erp/ai/assistant/turn", &body)
}

pub(super) fn post(
    port: u16,
    database: &str,
    group: &str,
    path: &str,
    body: &Value,
) -> http::Reply {
    let (cookies, csrf) = browser_login(port, database, group);
    post_in_session(port, path, body, &cookies, &csrf)
}

fn browser_login(port: u16, database: &str, group: &str) -> (String, String) {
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
    (cookies, csrf)
}

fn post_in_session(port: u16, path: &str, body: &Value, cookies: &str, csrf: &str) -> http::Reply {
    let headers = [
        ("cookie", cookies),
        ("x-csrf-token", csrf),
        ("origin", &format!("http://127.0.0.1:{port}")),
        ("sec-fetch-site", "same-origin"),
        ("content-type", "application/json"),
    ];
    http::request(port, "POST", path, &headers, &body.to_string())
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

#[test]
fn assistant_form_binds_the_offer_and_confirms_the_same_quotation_once() {
    quotation_form(false);
}

#[test]
fn assistant_form_approval_resumes_the_bound_quotation_once() {
    quotation_form(true);
}

fn quotation_form(review: bool) {
    use super::history_turn::exchange;
    const NAME: &str = "sale.order.action_draft_quotation";
    const TURN: &str = "4a62fe20-cd57-4e2a-9e92-13f742bbffbf";
    const UI: &str = "/erp/ai/assistant/ui";
    big(async move {
        let db = TestDb::create().await.unwrap();
        let retail = super::retail::install(&db).await;
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        let reviewer: i64 = tx
            .query("SELECT id FROM res_users WHERE login='catalog-base'", &[])
            .await
            .unwrap()[0]
            .get(0);
        let partner = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Contoh".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
        configure(&retail, &endpoint).await;
        let (port, _dir, serving) = serve(&db, &retail, &endpoint).await;
        let database = db.name().to_owned();
        let company = retail.company;
        let browser = tokio::task::spawn_blocking(move || {
            let admin = |path: &str, body: Value| {
                let response = post(port, &database, "base", path, &body);
                assert_eq!(response.status, 200, "admin route {path}");
                serde_json::from_str::<Value>(&response.body).unwrap()
            };
            if review {
                admin(
                    "/erp/json/2/ir.approval.policy/create",
                    json!({"vals_list":[{
                        "name":"Review quotation creation","principal_kind":"user","effect":"write",
                        "model":"sale.order","method":"action_draft_quotation","outcome":"approve",
                        "approver_user_ids":[[6,0,[reviewer]]]
                    }]}),
                );
            }
            let call = |path: &str, body: Value| {
                let reply = post(port, &database, "sales_team", path, &body);
                assert_eq!(reply.status, 200, "sales route {path}");
                serde_json::from_str::<Value>(&reply.body).unwrap()
            };
            let response = call(
                "/erp/ai/assistant/turn",
                json!({
                    "company_id":company,"request_id":TURN,
                    "message":"Create a draft quotation for Contoh.",
                    "ui_catalog":erp_addon_ai_base::ui::CATALOG_ID
                }),
            );
            let session = response["session_id"].as_i64().unwrap();
            assert!(response.get("operations").is_none());
            assert_eq!(response["ui"]["createSurface"]["surfaceId"], TURN);
            let describe = json!({"kind":"describe","company_id":company,"session_id":session,"request_id":TURN,"name":NAME});
            let schema = call(UI, describe.clone());
            assert_eq!(schema["readOnly"], false);
            assert_eq!(schema["target"], NAME);
            assert_eq!(
                schema["inputSchema"]["properties"]["partner_id"]["type"],
                "integer"
            );
            if !review {
                let record_action = call(
                    UI,
                    json!({"kind":"describe","company_id":company,
                    "name":"sale.order.action_confirm"}),
                );
                assert_eq!(record_action["inputSchema"]["required"], json!(["ids"]));
                assert_eq!(
                    record_action["inputSchema"]["properties"]["ids"]["minItems"],
                    1
                );
                let mut unoffered = describe.clone();
                unoffered["name"] = json!("sale.order.action_confirm");
                assert_eq!(
                    post(port, &database, "sales_team", UI, &unoffered).status,
                    403
                );
            }
            assert_eq!(post(port, &database, "purchase", UI, &describe).status, 403);
            let mut prepare = describe;
            prepare["kind"] = json!("prepare");
            prepare["arguments"] = json!({"partner_id":partner,"context":{}});
            assert_eq!(
                post(port, &database, "sales_team", UI, &prepare).status,
                422
            );
            prepare["arguments"] = json!({"partner_id":partner});
            let proposal = call(UI, prepare);
            assert_eq!(proposal["arguments"], json!({"partner_id":partner}));
            let mut confirm = json!({"kind":"confirm","company_id":company,"session_id":session,
                "request_id":TURN,"proposal_id":proposal["proposal_id"]});
            confirm["arguments"] = json!({"partner_id":1});
            assert_eq!(
                post(port, &database, "sales_team", UI, &confirm).status,
                422
            );
            confirm.as_object_mut().unwrap().remove("arguments");
            let first = call(UI, confirm.clone());
            assert_eq!(call(UI, confirm.clone()), first);
            let done = if review {
                let pending = &first["operation"];
                assert_eq!(pending["status"], "awaiting_approval");
                assert!(pending.get("result").is_none());
                let id = pending["approval_request_id"].as_i64().unwrap();
                let status = admin(
                    "/erp/json/2/ir.approval.request/erp_status",
                    json!({"request_id":id}),
                );
                assert_eq!(status["can_decide"], true);
                admin(
                    "/erp/json/2/ir.approval.request/erp_decide",
                    json!({
                    "request_id":id,"approve":true,"payload_sha256":status["payload_sha256"]}),
                );
                let resume = json!({"company_id":company,"approval_request_id":id});
                let completed = call("/erp/ai/assistant/resume", resume.clone());
                let duplicate = call("/erp/ai/assistant/resume", resume);
                assert_eq!(completed["result"], duplicate["result"]);
                assert_eq!(call(UI, confirm)["operation"], duplicate);
                completed
            } else {
                first["operation"].clone()
            };
            assert_eq!(done["status"], "completed");
            assert_eq!(done["result"]["res_model"], "sale.order");
        });
        let provider_turn = async {
            exchange(
                &provider,
                tool("find", "find_actions", json!({"query":NAME,"after":""})),
                "tool_calls",
            )
            .await;
            exchange(
                &provider,
                tool(
                    "draft",
                    "run_action",
                    json!({"name":NAME,
                "arguments_json":json!({"partner_id":partner}).to_string()}),
                ),
                "tool_calls",
            )
            .await;
            let review = exchange(
                &provider,
                json!({"role":"assistant","content":"ALLOW"}),
                "stop",
            )
            .await;
            assert!(review["tools"].as_array().is_none_or(Vec::is_empty));
        };
        let (_, response) = tokio::join!(provider_turn, browser);
        response.unwrap();
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        let counts = tx
            .query(
                "SELECT (SELECT count(*) FROM sale_order WHERE partner_id=$1),
            (SELECT count(*) FROM ai_operation WHERE turn_request=$2 AND completed)",
                &[&partner, &TURN],
            )
            .await
            .unwrap();
        assert_eq!(counts[0].get::<_, i64>(0), 1);
        assert_eq!(counts[0].get::<_, i64>(1), 1);
        tx.rollback().await.unwrap();
        drop(tx);
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn confirmed_order_count_uses_the_erp_result_instead_of_provider_arithmetic() {
    use super::history_turn::exchange;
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
            ask(
                port,
                &database,
                company,
                "sales_team",
                "Berapa jumlah pesanan penjualan terkonfirmasi? Hitung pesanan satu kali tanpa identitas dan nilai uang.",
                None,
            )
        });
        let answer = async {
            let read = tool(
                "confirmed",
                "aggregate_records",
                json!({"model":"sale.order","groupby":[],"domain":[["state","=","sale"]],
                    "aggregates":["id:count"],"order":"","limit":1}),
            );
            exchange(&provider, read, "tool_calls").await;
            let request = exchange(
                &provider,
                json!({"role":"assistant","content":"Jumlah pesanan naik 99% menjadi 98765. Tinjau penawaran yang belum dikonfirmasi."}),
                "stop",
            )
            .await;
            assert_eq!(
                tool_result(&request, "confirmed")["groups"][0]["id:count"],
                0
            );
        };
        let ((), response) = tokio::join!(answer, browser);
        let response = response.unwrap();
        assert_eq!(response.status, 200);
        let result: Value = serde_json::from_str(&response.body).unwrap();
        let text = result["text"].as_str().unwrap();
        assert!(text.split(|c: char| !c.is_ascii_digit()).any(|n| n == "0"));
        assert!(!text.contains("98765"));
        assert!(!text.contains("99%"));
        assert!(text.contains("**Analisis AI**\n\nTinjau penawaran yang belum dikonfirmasi."));
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn count_only_rejects_extra_measures_and_identity_groups_before_dispatch() {
    use super::history_turn::exchange;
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
            ask(
                port,
                &database,
                company,
                "sales_team",
                "Hitung jumlah pesanan penjualan per status. Tanpa nilai uang atau identitas.",
                None,
            )
        });
        let answer = async {
            let aggregate = |id: &str, group: &str, measures: Value| {
                tool(
                    id,
                    "aggregate_records",
                    json!({"model":"sale.order","groupby":[group],
                    "domain":[],"aggregates":measures,"order":"","limit":10}),
                )
            };
            let mixed = aggregate(
                "mixed",
                "currency_id",
                json!(["id:count", "amount_total:sum"]),
            );
            let first = exchange(&provider, mixed, "tool_calls").await;
            let tools = first["tools"].as_array().unwrap();
            let spec = &tools
                .iter()
                .find(|t| t["function"]["name"] == "aggregate_records")
                .unwrap()["function"]["parameters"];
            assert_eq!(
                spec["properties"]["aggregates"]["items"]["enum"],
                json!(["id:count"])
            );
            assert!(!tools.iter().any(|t| matches!(
                t["function"]["name"].as_str(),
                Some("search_records" | "read_relation" | "run_action")
            )));
            for (id, group) in [("names", "partner_id"), ("counts", "state")] {
                let request = exchange(
                    &provider,
                    aggregate(id, group, json!(["id:count"])),
                    "tool_calls",
                )
                .await;
                let rejection = request["messages"].as_array().unwrap().last().unwrap();
                let body: Value =
                    serde_json::from_str(rejection["content"].as_str().unwrap()).unwrap();
                assert_eq!(body["is_error"], true);
                assert!(
                    body["data"]["value"]["error"]
                        .as_str()
                        .unwrap()
                        .contains("only id:count")
                );
            }
            let request = exchange(
                &provider,
                json!({"role":"assistant","content":"Selesai."}),
                "stop",
            )
            .await;
            assert_eq!(
                tool_result(&request, "counts")["aggregates"],
                json!(["id:count"])
            );
        };
        let ((), response) = tokio::join!(answer, browser);
        assert_eq!(response.unwrap().status, 200);
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        let audit = tx
            .query(
                "SELECT count(*) FROM erp_event.ir_audit_entry WHERE outcome='read_ok'
            AND model='sale.order' AND method='web_read_group'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(audit[0].get::<_, i64>(0), 1);
        tx.rollback().await.unwrap();
        drop(tx);
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn dashboard_reads_are_audited_and_design_cannot_run_actions() {
    use super::history_turn::exchange;
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = super::retail::install(&db).await;
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
        configure(&retail, &endpoint).await;
        let (port, _dir, serving) = serve(&db, &retail, &endpoint).await;
        let company = retail.company;
        let database = db.name().to_owned();
        let first =
            tokio::task::spawn_blocking(move || browser_login(port, &database, "sales_team"))
                .await
                .unwrap();
        let submit = |task: Value, browser: &(String, String)| {
            let (cookies, csrf) = browser.clone();
            tokio::task::spawn_blocking(move || {
                let question = if task["mode"] == "capture" {
                    ""
                } else {
                    "Analyze the selected orders."
                };
                post_in_session(
                    port,
                    "/erp/ai/assistant/ui",
                    &json!({"kind":"dashboard", "company_id":company, "question":question, "task":task}),
                    &cookies,
                    &csrf,
                )
            })
        };
        let mut query = json!({"mode":"analyze","queries":[{"model":"sale.order","aggregates":["id:count"],"groupby":[],"domain":[["state","=","sale"]]}]});
        let mut forged = query.clone();
        forged["queries"][0]["groups"] = json!([{"id:count":98765}]);
        assert_eq!(submit(forged, &first).await.unwrap().status, 422);
        let mut denied = query.clone();
        denied["queries"][0]["model"] = json!("res.users");
        denied["queries"][0]["domain"] = json!([["password_hash", "ilike", "test%"]]);
        assert_eq!(submit(denied, &first).await.unwrap().status, 422);
        let captured = submit(
            json!({"mode":"capture","query":query["queries"][0]}),
            &first,
        )
        .await
        .unwrap();
        assert_eq!(captured.status, 200, "{}", captured.body);
        let proof = serde_json::from_str::<Value>(&captured.body).unwrap()["proof"]
            .as_str()
            .unwrap()
            .to_owned();
        query["queries"][0]["proof"] = json!(proof);
        let mut changed_scope = query["queries"][0].clone();
        changed_scope["domain"] = json!([["state", "=", "draft"]]);
        query["queries"].as_array_mut().unwrap().push(changed_scope);
        let (request, response) = tokio::join!(
            exchange(
                &provider,
                json!({"role":"assistant","content":"Sales reached 98765. Review the selected filters."}),
                "stop"
            ),
            submit(query.clone(), &first)
        );
        let response = response.unwrap();
        assert_eq!(response.status, 200, "{}", response.body);
        let result: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(result["text"], "Review the selected filters.");
        assert_eq!(result["sources"][0]["groups"][0]["id:count"], 0);
        let change = &result["sources"][0]["comparison"]["rows"][0]["__count"];
        assert_eq!(change["delta"], "0");
        assert!(change["percent"].is_null());
        assert!(result["sources"][1].get("comparison").is_none());
        assert!(!request.to_string().contains(&proof));
        assert!(request["messages"].to_string().contains("previous"));
        assert_eq!(
            result["sources"][0]["query"]["domain"],
            json!([["state", "=", "sale"]])
        );
        assert!(result.get("session_id").is_none());
        let offered = request["tools"].as_array().unwrap();
        assert!(offered.iter().all(|tool| matches!(
            tool["function"]["name"].as_str(),
            Some("find_models" | "describe_model" | "aggregate_records")
        )));
        assert!(request["messages"].to_string().contains("sale.order"));
        // Reusing a handle in a different session, even under the same account, gives only
        // the current reading. A copy of the proof cannot transfer historical access.
        let database = db.name().to_owned();
        let second =
            tokio::task::spawn_blocking(move || browser_login(port, &database, "sales_team"))
                .await
                .unwrap();
        let (_, repeated) = tokio::join!(
            exchange(
                &provider,
                json!({"role":"assistant","content":"Review the current figures."}),
                "stop"
            ),
            submit(query, &second)
        );
        let repeated = repeated.unwrap();
        assert_eq!(repeated.status, 200);
        let current: Value = serde_json::from_str(&repeated.body).unwrap();
        assert!(current["sources"][0].get("comparison").is_none());
        let design = json!({"mode":"design","cards":[],"filters":[],"actions":[{"title":"Orders","view_type":"list","model":"sale.order"}]});
        let (request, response) = tokio::join!(
            exchange(
                &provider,
                tool(
                    "refused",
                    "run_action",
                    json!({"name":"sale.order.action_confirm","arguments_json":"{}"})
                ),
                "tool_calls"
            ),
            submit(design, &second)
        );
        assert!(
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .all(|tool| tool["function"]["name"] == "describe_model")
        );
        assert_ne!(response.unwrap().status, 200);
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}
