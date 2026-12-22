// SPDX-License-Identifier: MIT OR Apache-2.0
//! The account owner reviews, checks and revokes a connection on an isolated tenant.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "fixture assertions"
)]
#[path = "support/multiuser_fixture.rs"]
mod multiuser_fixture;
#[path = "support/native_http.rs"]
mod native_http;

use multiuser_fixture::{Subject, run_with_assets};
use std::{
    path::Path,
    process::{Command, Stdio},
};

#[test]
#[ignore = "requires the web toolchain and Chromium"]
fn connect_ai_lifecycle() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let assets = tempfile::tempdir().unwrap();
    let node = move |script: &str| {
        let mut task = Command::new("bash");
        task.current_dir(root).args(["-ec",&format!("toolchain_env=$(scripts/web-toolchain.sh env); eval \"$toolchain_env\"; exec node web/scripts/{script}")]);
        task
    };
    assert!(
        node("build-human-ui.mjs --addons web")
            .env(
                "ERP_UI_COMPILER",
                Path::new(env!("CARGO_BIN_EXE_erp")).with_file_name("erp-ui-compile")
            )
            .env("ERP_UI_OUTPUT_DIR", assets.path())
            .status()
            .unwrap()
            .success()
    );
    run_with_assets(assets.path().to_owned(), move |f| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(f.native.client.execute("INSERT INTO ir_config_parameter(key,value) VALUES ('base.enable_programmatic_api_keys','True') ON CONFLICT (key) DO UPDATE SET value=EXCLUDED.value",&[])).unwrap();
        let mut browser = node("browser-mcp-connections.mjs")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        serde_json::to_writer(
            browser.stdin.take().unwrap(),
            &serde_json::json!({
                "origin":format!("http://127.0.0.1:{}",f.native.port),
                "login":f.user(Subject::A).login,
                "password":format!("{} & = fixture £ password", f.native.db.name())
            }),
        )
        .unwrap();
        assert!(
            browser.wait().unwrap().success(),
            "Failed MCP browser lifecycle"
        );
    });
}
