//! Runs the real `axm` binary the way an operator does, to show that a module from outside the
//! Autoxide repository is part of every command: settings, migrations, the OpenAPI document and
//! the MCP tool manifest. On SQLite, or on PostgreSQL when `TEST_DATABASE_URL` says so.

// A file under `tests/` is test code: a failure must stop at once and say where.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::{Command, Output};

use autoxide_testkit::TestDatabase;
use serde_json::Value;

/// Runs `axm <arguments>` in an empty directory of its own with exactly this environment, so
/// that no `.env` file or variable of the machine changes the result.
fn run_server(label: &str, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
    let directory: PathBuf =
        std::env::temp_dir().join(format!("axm-cli-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    // Cargo sets this variable when it compiles the test: the path of the binary it just built.
    let output = Command::new(env!("CARGO_BIN_EXE_axm"))
        .args(arguments)
        .current_dir(&directory)
        .env_clear()
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&directory);
    output
}

fn stdout(output: &Output) -> String {
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout.clone()).unwrap()
}

#[test]
fn the_program_has_its_own_name_and_version() {
    let printed = stdout(&run_server("version", &["--version"], &[]));
    assert_eq!(printed.trim(), concat!("axm ", env!("CARGO_PKG_VERSION")));
}

#[test]
fn settings_of_the_core_are_listed() {
    let printed = stdout(&run_server("env", &["config", "--env-example"], &[]));
    assert!(printed.contains("DATABASE_URL"), "{printed}");
}

/// `AUTOXIDE_MODULES` chooses the modules that run; a module added by the binary goes through the
/// same choice as the official ones, and is on when the setting is not given.
#[test]
fn the_module_can_be_turned_off_and_on_by_configuration() {
    let listed = |value: &str| {
        let output = run_server("modules", &["migrate", "status"], &[("AUTOXIDE_MODULES", value)]);
        stdout(&output).contains("m0001_create_entry")
    };
    assert!(listed("official"));
    // `menus`, `engage`, `catalog` cần `content`; `inventory`, `orders` cần `catalog`; `promotions`, `shipping` cần `orders`: tắt `content` thì phải tắt cả bảy, tắt một mình `content` bị từ chối.
    assert!(!listed(
        "official,-content,-menus,-engage,-catalog,-inventory,-orders,-promotions,-shipping"
    ));
    let alone = run_server("alone", &["config"], &[("AUTOXIDE_MODULES", "official,-content")]);
    assert_eq!(alone.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&alone.stderr).contains("menus"));
    // `moderation` không đòi module nào, và không module nào đòi nó: tắt một mình được.
    stdout(&run_server("quiet", &["config"], &[("AUTOXIDE_MODULES", "official,-moderation")]));
    // Named on its own: it comes with the modules it depends on.
    assert!(listed("core,content"));

    // A misspelt name is refused, and the message names the modules that exist — this one too.
    let wrong = run_server("typo", &["config"], &[("AUTOXIDE_MODULES", "official,article")]);
    assert_eq!(wrong.status.code(), Some(2));
    let message = String::from_utf8_lossy(&wrong.stderr).into_owned();
    assert!(message.contains("AUTOXIDE_MODULES"), "{message}");
    assert!(message.contains("content"), "{message}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn migrations_openapi_and_mcp_include_the_module() {
    TestDatabase::run(async |test| {
        let environment = [("DATABASE_URL", test.url())];

        let pending = stdout(&run_server("status", &["migrate", "status"], &environment));
        assert!(pending.contains("m0001_create_entry"), "{pending}");
        stdout(&run_server("up", &["migrate", "up"], &environment));
        // Applied together with the migrations of the official modules: nothing is left to do.
        let applied = stdout(&run_server("applied", &["migrate", "status"], &environment));
        assert!(applied.contains(", 0 pending"), "{applied}");

        // Migration của module lùi được rồi chạy lại (`down` rồi `up`) trên một database có đủ module của core.
        stdout(&run_server("down", &["migrate", "down", "content", "--steps", "10"], &environment));
        // `menus` cũng lùi được độc lập với `content` (hai module không có bảng chung).
        stdout(&run_server(
            "down-menus",
            &["migrate", "down", "menus", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-engage",
            &["migrate", "down", "engage", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-inventory",
            &["migrate", "down", "inventory", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-promotions",
            &["migrate", "down", "promotions", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-shipping",
            &["migrate", "down", "shipping", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-orders",
            &["migrate", "down", "orders", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-catalog",
            &["migrate", "down", "catalog", "--steps", "30"],
            &environment,
        ));
        stdout(&run_server(
            "down-customers",
            &["migrate", "down", "customers", "--steps", "10"],
            &environment,
        ));
        stdout(&run_server(
            "down-moderation",
            &["migrate", "down", "moderation", "--steps", "10"],
            &environment,
        ));
        let reverted = stdout(&run_server("reverted", &["migrate", "status"], &environment));
        assert!(!reverted.contains(", 0 pending"), "{reverted}");
        stdout(&run_server("again", &["migrate", "up"], &environment));
        let again = stdout(&run_server("again-status", &["migrate", "status"], &environment));
        assert!(again.contains(", 0 pending"), "{again}");

        let openapi: Value =
            serde_json::from_str(&stdout(&run_server("openapi", &["openapi"], &environment)))
                .unwrap();
        let create = &openapi["paths"]["/api/v1/content/entries"]["post"];
        // The core prefixes operation ids with the module name, so they are unique across modules.
        assert_eq!(create["operationId"], "content_create_entry", "{create}");
        // Official modules are still there.
        assert!(openapi["paths"]["/api/v1/auth/me"].is_object());
        // Endpoint công khai của `menus` có trong tài liệu OpenAPI.
        assert!(openapi["paths"]["/api/v1/menus/public/{location}"]["get"].is_object());
        assert!(openapi["paths"]["/api/v1/engage/public/features"]["get"].is_object());
        assert!(openapi["paths"]["/api/v1/catalog/public/products"]["get"].is_object());
        assert!(openapi["paths"]["/api/v1/customers/me"]["get"].is_object());

        let manifest: Value =
            serde_json::from_str(&stdout(&run_server("mcp", &["mcp-manifest"], &environment)))
                .unwrap();
        let tools: Vec<&str> = manifest["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect();
        assert!(tools.contains(&"content.list_entries"), "{tools:?}");
        assert!(tools.contains(&"menus.get_menu"), "{tools:?}");
        assert!(tools.contains(&"catalog.get_product"), "{tools:?}");
        assert!(tools.contains(&"moderation.list_review_items"), "{tools:?}");
    })
    .await
    .unwrap();
}

/// Thông báo lỗi và `--help` phải gọi chương trình bằng tên của server (`axm`), không phải `autoxide`.
#[test]
fn messages_use_the_name_of_this_program() {
    let help = stdout(&run_server("help", &["user", "create", "--help"], &[]));
    assert!(help.contains("axm"), "{help}");
    assert!(!help.contains("autoxide user"), "{help}");

    // Chưa migrate thì lệnh hướng dẫn chạy `axm migrate up`.
    let output = run_server("nodb", &["user", "list"], &[("DATABASE_URL", "sqlite::memory:")]);
    let shown = String::from_utf8_lossy(&output.stderr).into_owned()
        + &String::from_utf8_lossy(&output.stdout);
    assert!(!shown.contains("autoxide migrate"), "{shown}");
}
