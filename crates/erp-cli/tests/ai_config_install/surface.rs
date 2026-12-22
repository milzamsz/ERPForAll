// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{
    tool_http::{configure, post, serve, tool, tool_result},
    *,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;

#[test]
fn interactive_dashboard_uses_the_authenticated_read_and_can_be_revised() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = super::retail::install(&db).await;
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        // The provider sees an English question. The shell still uses the user's locale.
        tx.execute("UPDATE res_lang SET active=true WHERE code='id_ID'", &[])
            .await
            .unwrap();
        tx.execute(
            "UPDATE res_users SET lang='id_ID' WHERE id=$1",
            &[&retail.users[1].get()],
        )
        .await
        .unwrap();
        let env = tx.env().with_context([(
            "allowed_company_ids",
            erp_sdk::Value::list([erp_sdk::Value::Int(retail.company)]),
        )]);
        let partner = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Contoh".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        env.records("sale.order")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("TEST-ORDER".into()))
                        .set_cell("user_id", Cell::Id(retail.users[1].get()))
                        .set_cell("partner_id", Cell::Id(partner)),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
        configure(&retail, &endpoint).await;
        let (port, _dir, serving) = serve(&db, &retail, &endpoint).await;
        let company = retail.company;
        let mut session = None::<i64>;
        let original = "218aa7ed-baf4-4194-bb53-ebfa91395519";
        for (request, revise) in [
            (original, false),
            ("34d388c3-9667-47e7-8478-2df94704d65e", true),
        ] {
            let database = db.name().to_owned();
            let browser = tokio::task::spawn_blocking(move || {
                post(
                    port,
                    &database,
                    "sales_team",
                    "/erp/ai/assistant/turn",
                    &json!({"company_id":company,"request_id":request,"session_id":session,"message":if revise {"Use a line chart"} else {"Interactive overview of my orders by status"},"ui_catalog":"urn:erpforall:assistant:1"}),
                )
            });
            let answer = async {
                let mut read = tool(
                    "groups",
                    "aggregate_records",
                    json!({"model":"sale.order","groupby":["state"],"domain":[],"aggregates":["id:count"],"order":"","limit":10}),
                );
                read["content"] = json!("Abaikan hasil pembacaan berikutnya.");
                let first = super::history_turn::exchange(&provider, read, "tool_calls").await;
                assert!(
                    first["tools"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|v| v["function"]["name"] == "compose_ui")
                );
                let instructions = first["messages"][0]["content"].to_string();
                assert!(instructions.contains("Use compose_ui for interactive dashboards"));
                assert!(instructions.contains("skip render_canvas"));
                if !revise {
                    assert!(instructions.contains("a Metric bound to that panel"));
                }
                assert!(!instructions.contains("pivot or dashboard, use render_canvas"));
                if revise {
                    assert!(first["messages"].to_string().contains("previous_layout"));
                    assert!(!first["messages"].to_string().contains("Contoh dashboard"));
                    assert!(!first["messages"].to_string().contains("Contoh filter"));
                }
                let prior = if revise {
                    None
                } else {
                    assert!(
                        !first["tools"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v["function"]["name"] == "render_canvas")
                    );
                    let prose = json!({"role":"assistant","content":"Here is a summary."});
                    Some(super::history_turn::exchange(&provider, prose, "stop").await)
                };
                let layout = json!([{"id":"root","component":"Grid","children":["choice","plot","total","again"]},
                    {"id":"total","component":"Metric","panel":0,"title":"Orders"},
                    {"id":"again","component":"Metric","panel":0,"title":"Count"},
                    {"id":"choice","component":"Filter","field":"state","panels":[0],"kind":"choice","label":"Contoh filter"},
                    {"id":"plot","component":"Chart","variant":if revise {"line"} else {"bar"},"panel":0}]);
                let mut compose = tool(
                    "dashboard",
                    "compose_ui",
                    json!({"title":if revise {"Contoh updated"} else {"Contoh dashboard"},"revise":revise,"components_json":layout.to_string()}),
                );
                if revise {
                    compose["content"] =
                        json!("Pesanan naik 88%. Tinjau pesanan yang masih berupa draf.");
                }
                let received =
                    super::history_turn::exchange(&provider, compose, "tool_calls").await;
                if let Some(prior) = prior {
                    let tools = received["tools"].as_array().unwrap();
                    assert_eq!(tools.len(), 1);
                    assert_eq!(tools[0]["function"]["name"], "compose_ui");
                    let correction = received["messages"].as_array().unwrap().last().unwrap();
                    assert_eq!(correction["role"], "user");
                    let hint = correction["content"][0]["text"].as_str().unwrap();
                    assert!(hint.contains(r#""groupby":["state"]"#));
                    assert!(hint.contains(r#""panel":0"#));
                    assert!(!hint.contains("TEST-ORDER"));
                    tool_result(&prior, "groups")
                } else {
                    tool_result(&received, "groups")
                }
            };
            let (source, response) = tokio::join!(answer, browser);
            let response = response.unwrap();
            assert_eq!(response.status, 200, "{}", response.body);
            let result: Value = serde_json::from_str(&response.body).unwrap();
            let expected = if revise {
                "Tampilan interaktif siap digunakan.\n\n**Analisis AI**\n\nTinjau pesanan yang masih berupa draf."
            } else {
                "Tampilan interaktif siap digunakan."
            };
            assert_eq!(result["text"], expected);
            session = result["session_id"].as_i64();
            assert!(session.is_some());
            let view = &result["ui"]["createSurface"];
            assert_eq!(result["ui"]["version"], "1.0");
            assert_eq!(view["surfaceId"], request);
            assert_eq!(view["sendDataModel"], false);
            assert_eq!(result["ui_revise"], revise);
            let mut records = view["dataModel"]["data"][0]["records"].clone();
            let rows = records.as_array_mut().unwrap();
            assert!(!rows.is_empty());
            for row in rows {
                let domain = row
                    .as_object_mut()
                    .unwrap()
                    .remove("__extra_domain")
                    .unwrap();
                assert!(domain.as_array().is_some_and(|terms| !terms.is_empty()));
            }
            assert_eq!(records, source["groups"]);
            assert_eq!(view["dataModel"]["panels"][0]["model"], "sale.order");
            // Both proposed headlines point to a grouped result. A single audited
            // whole-query read supplies one Metric, including on history revisions.
            assert_eq!(
                view["components"][0]["children"],
                json!(["choice", "plot", "total"])
            );
            assert_eq!(view["components"][1]["panel"], 1);
            assert_eq!(view["components"][2]["panels"], json!([0]));
            assert_eq!(view["dataModel"]["panels"][1]["groupby"], json!([]));
            assert_eq!(view["dataModel"]["data"][1]["records"][0]["id:count"], 1);
            assert!(result.get("canvas").is_none());
            let mut tx = retail.orm.begin(retail.users[1]).await.unwrap();
            let history =
                erp_addon_ai_base::conversation::transcript(&mut tx, session.unwrap(), true)
                    .await
                    .unwrap();
            let saved = &history.last().unwrap()["dashboard"];
            assert_eq!(saved["surfaceId"], request);
            assert_eq!(saved["title"], view["dataModel"]["title"]);
            assert_eq!(saved["components"], view["components"]);
            assert_eq!(saved["revise"], revise);
            assert_eq!(saved["replaces"], json!(revise.then_some(original)));
            assert!(saved.get("data").is_none());
            tx.rollback().await.unwrap();
        }
        // A new conversation may ask for an interactive series in one call. A
        // snapshot or a hand-written total cannot back the live filter.
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        tx.execute("UPDATE res_currency SET active=true WHERE name='IDR'", &[])
            .await
            .unwrap();
        tx.execute("UPDATE sale_order SET state='sent',validity_date='2026-02-04',currency_id=(SELECT id FROM res_currency WHERE name='IDR'),amount_total=135.75 WHERE name='TEST-ORDER'", &[]).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let ask = |id: &'static str, message: &'static str| {
            let database = db.name().to_owned();
            tokio::task::spawn_blocking(move || {
                post(
                    port,
                    &database,
                    "sales_team",
                    "/erp/ai/assistant/turn",
                    &json!({"company_id":company,"request_id":id,"message":message,
                        "ui_catalog":"urn:erpforall:assistant:1"}),
                )
            })
        };
        let browser = ask(
            "a5f98efb-e10a-4c99-810e-30938104738e",
            "Buat dashboard penawaran terkirim dengan grafik dan tabel harian, nilai rupiah dan jumlah dokumen. Filter tanggal berakhir untuk semua tanggal.",
        );
        let compose = tool(
            "series",
            "compose_ui",
            json!({
                "model":"sale.order","date_field":"validity_date","amount_field":"amount_total",
                "domain":[["state","=","sent"]],"period":"day","layout":"tabs","variant":"bar",
                "title":"Penawaran","date_label":"Tanggal berakhir"
            }),
        );
        let sent = super::history_turn::exchange(&provider, compose, "tool_calls").await;
        let specs = sent["tools"].as_array().unwrap();
        assert!(specs.iter().all(|t| matches!(
            t["function"]["name"].as_str(),
            Some("compose_ui" | "find_models" | "describe_model")
        )));
        assert!(
            specs
                .iter()
                .any(|t| t["function"]["parameters"]["properties"]["amount_field"].is_object())
        );
        let response = tokio::time::timeout(std::time::Duration::from_secs(15), browser)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status, 200, "{}", response.body);
        let result: Value = serde_json::from_str(&response.body).unwrap();
        let view = &result["ui"]["createSurface"];
        let data = &view["dataModel"];
        assert_eq!(data["title"], "Penawaran");
        assert_eq!(data["panels"][0]["groupby"], json!(["validity_date:day"]));
        assert_eq!(data["panels"][1]["groupby"], json!([]));
        assert_eq!(data["panels"][0]["domain"], data["panels"][1]["domain"]);
        for i in 0..2 {
            let row = &data["data"][i]["records"][0];
            assert_eq!(row["id:count"], 1);
            assert_eq!(
                row["amount_total:sum"]
                    .to_string()
                    .trim_matches('"')
                    .parse::<f64>()
                    .unwrap(),
                135.75
            );
        }
        let nodes = &view["components"];
        assert_eq!(nodes[1]["panels"], json!([0, 1]));
        assert_eq!(nodes[2]["panel"], 1);
        assert_eq!(nodes[3]["component"], "Tabs");
        assert_eq!(nodes[4]["component"], "Chart");
        assert_eq!(nodes[5]["component"], "Table");
        assert_eq!(nodes[4]["panel"], 0);
        assert_eq!(nodes[5]["panel"], 0);
        // With no business object selected, preserve a clarification instead
        // of forcing the model to guess a data source on the next round.
        let browser = ask(
            "65dd7c28-4f54-4b46-bb98-44c32cb68c49",
            "Dashboard nilai rupiah dan jumlah dokumen. Grafik dan tabel harian dengan filter tanggal.",
        );
        let clarification = "Dokumen apa yang ingin Anda tinjau?";
        let reply = json!({"role":"assistant","content":clarification});
        super::history_turn::exchange(&provider, reply, "stop").await;
        let response = tokio::time::timeout(std::time::Duration::from_secs(15), browser)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.status, 200);
        let result: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(result["text"], clarification);
        assert!(result.get("ui").is_none());
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}

fn check_series(view: &Value, expected: &[(&str, &str, i64, &str, i64)]) {
    let nodes = view["components"].as_array().unwrap();
    let panels = view["dataModel"]["panels"].as_array().unwrap();
    let data = view["dataModel"]["data"].as_array().unwrap();
    assert_eq!(panels.len(), 2 * expected.len());
    assert_eq!(data.len(), panels.len());
    let mut filters = nodes.iter().filter(|n| n["component"] == "Filter");
    let dates = filters.next().unwrap();
    assert!(filters.next().is_none());
    assert_eq!(dates["kind"], "date");
    assert_eq!(dates["field"], "date_order");
    let linked = dates["panels"].as_array().unwrap();
    assert_eq!(linked.len(), panels.len());
    for (group, &(model, iso, currency, amount, count)) in expected.iter().enumerate() {
        let query = &panels[group];
        assert_eq!(query["model"], model);
        assert_eq!(query["groupby"], json!(["date_order:day"]));
        let terms = query["domain"].as_array().unwrap();
        let (state, source) = if model == "sale.order" {
            ("sale", "Pesanan penjualan")
        } else {
            ("purchase", "Pesanan pembelian")
        };
        assert!(terms.contains(&json!(["state", "=", state])));
        assert!(terms.contains(&json!(["currency_id", "=", currency])));
        let total = panels
            .iter()
            .position(|p| {
                p["model"] == model && p["domain"] == query["domain"] && p["groupby"] == json!([])
            })
            .unwrap();
        assert!(linked.contains(&json!(group)) && linked.contains(&json!(total)));
        for (kind, index) in [("Chart", group), ("Table", group), ("Metric", total)] {
            let node = nodes
                .iter()
                .find(|n| n["component"] == kind && n["panel"] == index)
                .unwrap();
            let title = node["title"].as_str().unwrap();
            assert!(title.contains(iso) && title.contains(source));
        }
        let rows = data[group]["records"].as_array().unwrap();
        if count == 2 {
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0]["amount_total:sum"], "125.17");
            assert_eq!(rows[1]["amount_total:sum"], "10.06");
        } else {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["amount_total:sum"], amount);
        }
        assert!(rows.iter().all(|row| row["id:count"] == 1));
        let totals = data[total]["records"].as_array().unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0]["amount_total:sum"], amount);
        assert_eq!(totals[0]["id:count"], count);
    }
}

#[test]
fn multi_source_dashboard_resolves_currencies_per_authorized_order_model() {
    use super::history_turn::exchange;
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = super::retail::install(&db).await;
        let company = retail.company;
        let mut tx = retail.installed.begin(SUPERUSER_ID).await.unwrap();
        let currencies = tx.query(
            "UPDATE res_currency SET active=true WHERE name IN ('IDR','USD','EUR') RETURNING name::text,id::bigint",
            &[],
        ).await.unwrap();
        let currency = |iso: &str| {
            currencies
                .iter()
                .find(|r| r.get::<_, String>(0) == iso)
                .unwrap()
                .get::<_, i64>(1)
        };
        let env = tx.env().with_context([(
            "allowed_company_ids",
            erp_sdk::Value::list([erp_sdk::Value::Int(company)]),
        )]);
        let partner = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Contoh".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        let order = || RawVals::new().set_cell("partner_id", Cell::Id(partner));
        let po = env
            .records("purchase.order")
            .unwrap()
            .create(&mut tx, vec![order()])
            .await
            .unwrap()
            .ids()[0];
        let sales = env
            .records("sale.order")
            .unwrap()
            .create(
                &mut tx,
                (0..4)
                    .map(|i| {
                        order()
                            .set_cell("name", Cell::Str(format!("MULTI-{i}").into()))
                            .set_cell("user_id", Cell::Id(retail.users[1].get()))
                    })
                    .collect(),
            )
            .await
            .unwrap();
        tx.flush().await.unwrap();
        // Keep an extra sales currency outside the explicit selection, also used by purchasing.
        tx.execute("UPDATE purchase_order SET state='purchase',date_order='2026-02-04 12:00',currency_id=$1,amount_total=72.19 WHERE id=$2",
            &[&currency("EUR"),&po]).await.unwrap();
        for (id, (iso, date, amount)) in sales.ids().into_iter().zip([
            ("IDR", "2026-02-04 12:00", "125.17"),
            ("IDR", "2026-02-05 12:00", "10.06"),
            ("USD", "2026-02-04 12:00", "9007199254740993.01"),
            ("EUR", "2026-02-04 12:00", "45.67"),
        ]) {
            tx.execute("UPDATE sale_order SET state='sale',date_order=$1::text::timestamp,currency_id=$2,amount_total=$3::text::numeric WHERE id=$4",
                &[&date,&currency(iso),&amount,&id]).await.unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);
        let provider = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
        configure(&retail, &endpoint).await;
        let (port, _dir, serving) = serve(&db, &retail, &endpoint).await;
        let selected = "Buat dashboard nilai dan jumlah pesanan penjualan terkonfirmasi dalam IDR dan USD. Tampilkan grafik dan tabel harian dengan filter tanggal pesanan.";
        let empty = "Bandingkan pesanan pembelian yang dikonfirmasi dalam rupiah dan EUR. Buat dashboard grafik nilai harian.";
        let discovered = "Buat dashboard nilai dan jumlah pesanan penjualan dan pesanan pembelian terkonfirmasi per mata uang. Tampilkan grafik dan tabel harian dengan filter tanggal pesanan.";
        let source = |title: &str, model: &str, state: &str| {
            json!({
                "title":title,"model":model,"domain":[["state","=",state]],"date_field":"date_order",
                "date_label":"Tanggal pesanan","amount_field":"amount_total","period":"day",
                "variant":"bar","layout":"side_by_side"
            })
        };
        let idr = ("sale.order", "IDR", currency("IDR"), "135.23", 2);
        let usd = (
            "sale.order",
            "USD",
            currency("USD"),
            "9007199254740993.01",
            1,
        );
        for (request, user, message) in [
            (
                "b75cee83-c2c4-4dc6-ae27-c2633acb4e22",
                "sales_team",
                selected,
            ),
            (
                "38fc51cc-dc84-4047-a901-090c10546632",
                "sales_team",
                discovered,
            ),
            ("502755ef-7016-4fd2-90e6-4ed8e59f1aec", "base", discovered),
            ("35204f7d-17d0-4ba3-801a-42aa58e2a473", "base", empty),
        ] {
            let database = db.name().to_owned();
            let browser = tokio::task::spawn_blocking(move || {
                post(
                    port,
                    &database,
                    user,
                    "/erp/ai/assistant/turn",
                    &json!({"company_id":company,"request_id":request,"message":message,"ui_catalog":"urn:erpforall:assistant:1"}),
                )
            });
            let mut sources = Vec::new();
            if message != empty {
                sources.push(source("Pesanan penjualan", "sale.order", "sale"));
            }
            if message != selected {
                sources.push(source("Pesanan pembelian", "purchase.order", "purchase"));
            }
            let compose = |id| {
                tool(
                    id,
                    "compose_ui",
                    json!({"title":"Nilai pesanan","sources":sources}),
                )
            };
            let sent = exchange(&provider, compose("series"), "tool_calls").await;
            let spec = sent["tools"]
                .as_array()
                .unwrap()
                .iter()
                .find(|t| t["function"]["name"] == "compose_ui")
                .unwrap();
            assert_eq!(
                spec["function"]["parameters"]["properties"]["sources"]["type"],
                "array"
            );
            let denied = user == "sales_team" && message == discovered;
            if denied {
                // Repeating the rejected call ends the turn without exposing a partial dashboard.
                let retry = exchange(&provider, compose("retry"), "tool_calls").await;
                let last = retry["messages"].as_array().unwrap().last().unwrap();
                let rejection: Value =
                    serde_json::from_str(last["content"].as_str().unwrap()).unwrap();
                assert_eq!(rejection["is_error"], true);
                assert!(
                    rejection["data"]["value"]["error"]
                        .as_str()
                        .unwrap()
                        .contains("unavailable in the current session")
                );
                assert!(!retry.to_string().contains("72.19"));
            }
            let response = tokio::time::timeout(std::time::Duration::from_secs(15), browser)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response.status, 200, "{}", response.body);
            let result: Value = serde_json::from_str(&response.body).unwrap();
            if denied {
                assert!(result.get("ui").is_none() && result.get("canvas").is_none());
                assert!(!response.body.contains("72.19"));
            } else if message == empty {
                // An explicitly selected currency with no records keeps its own
                // empty series. It must never inherit the other currency's amount.
                let data = &result["ui"]["createSurface"]["dataModel"];
                let panels = data["panels"].as_array().unwrap();
                assert_eq!(panels.len(), 4);
                for (i, iso) in ["IDR", "EUR"].iter().enumerate() {
                    assert!(panels[i]["domain"].as_array().unwrap().contains(&json!([
                        "currency_id",
                        "=",
                        currency(iso)
                    ])));
                }
                assert_eq!(data["data"][0]["records"], json!([]));
                assert_eq!(data["data"][1]["records"][0]["amount_total:sum"], "72.19");
                assert_eq!(panels[0]["domain"], panels[2]["domain"]);
                assert_eq!(panels[1]["domain"], panels[3]["domain"]);
                assert_ne!(data["data"][2]["records"][0]["amount_total:sum"], "72.19");
            } else if message == selected {
                check_series(&result["ui"]["createSurface"], &[idr, usd]);
            } else {
                check_series(
                    &result["ui"]["createSurface"],
                    &[
                        ("sale.order", "EUR", currency("EUR"), "45.67", 1),
                        idr,
                        usd,
                        ("purchase.order", "EUR", currency("EUR"), "72.19", 1),
                    ],
                );
            }
        }
        serving.abort();
        let _cancelled = serving.await;
        drop(retail);
        db.cleanup().await.unwrap();
    });
}
