// SPDX-License-Identifier: MIT OR Apache-2.0
//! The compiled web client requests and reviews a preference change in separate sessions.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "support/multiuser_fixture.rs"]
mod multiuser_fixture;
#[path = "support/native_http.rs"]
mod native_http;

use multiuser_fixture::{Subject, UserSpec, run_with_assets, success};
use serde_json::json;
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

#[test]
fn a_reviewed_change_finishes_in_the_requesters_browser() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let compiler = Path::new(env!("CARGO_BIN_EXE_erp")).with_file_name("erp-ui-compile");
    let assets = tempfile::tempdir().unwrap();
    let built = Command::new("bash").current_dir(root)
        .env("ERP_UI_COMPILER", compiler)
        .env("ERP_UI_OUTPUT_DIR", assets.path())
        .args(["-ec", "toolchain_env=$(scripts/web-toolchain.sh env); eval \"$toolchain_env\"; exec node web/scripts/build-human-ui.mjs --addons web,approvals"])
        .status().unwrap();
    assert!(built.success(), "approval browser assets did not build");
    run_with_assets(assets.path().to_owned(), move |f| {
        success(&native_http::json_post(
            f.native.port,
            &f.native.cookies,
            "/erp/module/install",
            r#"{"modules":["purchase_approvals"]}"#,
        ));
        let workflows = f.xmlid("approvals", "configuration_action");
        let unauthorized = f.rpc(
            Subject::A,
            "ir.actions.client",
            "erp_load_web_client_action",
            json!({"ids":[workflows], "wire_major":1}),
        );
        assert_eq!(
            unauthorized.status, 403,
            "configuration requires an administrator"
        );
        let sender = f.user(Subject::A);
        let reviewer = f.user(Subject::Admin);
        let final_reviewer = f.provision(UserSpec {
            login: "compliance-reviewer",
            company: reviewer.company,
            companies: vec![reviewer.company, sender.company],
            groups: vec![f.group("group_user")],
        });
        let recipient = success(&f.rpc(
            Subject::Admin,
            "res.users",
            "read",
            json!({"ids":[sender.id],"fields":["partner_id"]}),
        ));
        let partner = &recipient[0]["partner_id"];
        let partner = partner.as_i64().or_else(|| partner[0].as_i64()).unwrap();
        success(&f.rpc(
            Subject::Admin,
            "res.users",
            "write",
            json!({"ids":[sender.id],"vals":{"notification_type":"inbox"}}),
        ));
        let product = success(&f.rpc(
            Subject::Admin,
            "product.template",
            "create",
            json!({"vals_list":[{"name":"Delivery schedule","company_id":null}]}),
        ))[0]
            .as_i64()
            .unwrap();
        success(&f.rpc(
            Subject::Admin,
            "product.template",
            "thread_post",
            json!({
                "ids":[product], "post":{"body":"The delivery date is confirmed.",
                "subject":"Delivery scheduled","partner_ids":[partner]}
            }),
        ));

        // A purchasing manager can cover the sole stage. Confirmation still runs as
        // that manager in the web client and leaves an auditable skip, never a signature.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let item: i64 = runtime
            .block_on(f.native.client.query_one(
                "SELECT id FROM product_product WHERE product_tmpl_id=$1",
                &[&product],
            ))
            .unwrap()
            .get(0);
        let vendor = success(&f.rpc(
            Subject::Admin,
            "res.partner",
            "create",
            json!({"vals_list":[{"name":"Contoh Supplies"}]}),
        ))[0]
            .as_i64()
            .unwrap();
        let order = success(&f.rpc(
            Subject::Admin,
            "purchase.order",
            "create",
            json!({"vals_list":[{"partner_id":vendor,"company_id":reviewer.company,
               "order_line":[[0,0,{"product_id":item,"product_qty":2,"price_unit":25}]]}]}),
        ))[0]
            .as_i64()
            .unwrap();
        success(&f.rpc(Subject::Admin,"ir.approval.policy","erp_publish_workflow",json!({
            "workflow":{"name":"Purchase authority","active":true,"company_id":reviewer.company,
            "effect":"write","principal_kind":"user","model":"purchase.order","method":"button_confirm",
            "review_mode":"workflow","requester_authority":"own",
            "review_steps":[{"name":"Purchasing","group_ids":[f.xmlid("purchase","group_purchase_manager")],"user_ids":[]}]}
        })));

        let mut browser = Command::new("bash").current_dir(root)
            .args(["-ec", "toolchain_env=$(scripts/web-toolchain.sh env); eval \"$toolchain_env\"; exec node web/scripts/browser-approval.mjs"])
            .stdin(Stdio::piped()).spawn().unwrap();
        let input = json!({"origin":format!("http://127.0.0.1:{}", f.native.port),
            "requester":sender.login, "reviewer":reviewer.login,
            "purchaseAction":f.xmlid("purchase","purchase_form_action"),
            "purchaseMenu":f.xmlid("purchase","menu_purchase_form_action"),"order":order,
            "configurationAction":f.xmlid("approvals","workflows_window"),
            "legacyConfigurationAction":workflows,
            "legacyRequestAction":f.xmlid("approvals","requests_action"),
            "configurationMenu":f.xmlid("approvals","workflows_menu"),
            "finalReviewer":final_reviewer.login,
            "finalPassword":format!("{} & = boundary £ password", f.native.db.name()),
            "password":format!("{} & = fixture £ password", f.native.db.name())});
        browser
            .stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        assert!(
            browser.wait().unwrap().success(),
            "compiled approval flow failed"
        );
        let receipt=runtime.block_on(f.native.client.query_one(
            "SELECT po.state,r.state,r.requester_id,r.skipped_steps ? '1',
                NOT EXISTS(SELECT FROM ir_approval_decision d WHERE d.request_id=r.id)
             FROM purchase_order po JOIN ir_approval_request r ON r.target_model='purchase.order' AND r.document_id=po.id
             WHERE po.id=$1",&[&order])).unwrap();
        assert_eq!(receipt.get::<_, &str>(0), "purchase");
        assert_eq!(receipt.get::<_, &str>(1), "executed");
        assert_eq!(receipt.get::<_, i64>(2), reviewer.id);
        assert!(receipt.get::<_, bool>(3) && receipt.get::<_, bool>(4));
        let saved = success(&f.rpc(
            Subject::Admin,
            "res.users",
            "read",
            json!({"ids":[sender.id],"fields":["phone","write_uid"]}),
        ));
        assert_eq!(saved[0]["phone"], "12345678");
        let actor = &saved[0]["write_uid"];
        assert_eq!(
            actor.as_i64().or_else(|| actor[0].as_i64()),
            Some(sender.id)
        );
    });
}
