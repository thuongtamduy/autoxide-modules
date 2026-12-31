//! Tool MCP đi cùng endpoint của nó, ở mọi module của repo: đọc tài liệu OpenAPI và danh sách tool của chính chương trình `axm`.
//!
//! endpoint chờ người duyệt lệnh của agent thì tool cũng chờ, và ngược lại. Có tool hay không, cùng quyền, nhận `version`: luật `mcp-parity` của
//! `cargo autoxide check` lo, với cùng các file `mcp-parity-pairs.txt` mà test này đọc.

// A file under `tests/` is test code: a failure must stop at once and say where.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::process::Command;

use autoxide_testkit::TestDatabase;
use serde_json::Value;

const MODULES: [&str; 10] = [
    "catalog",
    "content",
    "customers",
    "engage",
    "inventory",
    "menus",
    "moderation",
    "orders",
    "promotions",
    "shipping",
];

/// Tool mang tên khác endpoint cùng việc, từ `mcp-parity-pairs.txt` của các module: (tool, `METHOD /đường/dẫn`).
fn pairs() -> Vec<(String, String)> {
    let modules = concat!(env!("CARGO_MANIFEST_DIR"), "/../modules");
    let files = MODULES.iter().map(|module| format!("{modules}/{module}/mcp-parity-pairs.txt"));
    let texts = files.filter_map(|file| std::fs::read_to_string(file).ok());
    let mut found = Vec::new();
    for text in texts {
        let lines = text.lines().filter(|line| !line.starts_with('#'));
        let lines = lines.filter_map(|line| line.split_once(' '));
        found.extend(lines.map(|(tool, key)| (tool.to_owned(), key.to_owned())));
    }
    found
}

struct Endpoint {
    /// `METHOD /đường/dẫn`.
    key: String,
    waits_for_approval: bool,
}

/// Chạy `axm <command>` trong thư mục trống của riêng nó, đọc JSON nó in ra.
fn printed(command: &str, database: &str) -> Value {
    let place = std::env::temp_dir().join(format!("axm-{command}-{}", std::process::id()));
    std::fs::create_dir_all(&place).unwrap();
    let answer = Command::new(env!("CARGO_BIN_EXE_axm"))
        .arg(command)
        .current_dir(&place)
        .env_clear()
        .env("DATABASE_URL", database)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&place);
    assert!(answer.status.success(), "{}", String::from_utf8_lossy(&answer.stderr));
    serde_json::from_slice(&answer.stdout).unwrap()
}

/// `name` thuộc một module của repo này: `separator` là dấu sau tên module (`.` ở tool, `_` ở `operationId`).
fn of_repo(name: &str, separator: char) -> bool {
    name.split_once(separator).is_some_and(|(module, _)| MODULES.contains(&module))
}

/// Theo `operationId`.
fn endpoints(document: &Value) -> BTreeMap<String, Endpoint> {
    let mut found = BTreeMap::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let Some(id) = operation["operationId"].as_str().filter(|id| of_repo(id, '_')) else {
                continue;
            };
            let endpoint = Endpoint {
                key: format!("{} {path}", method.to_uppercase()),
                waits_for_approval: operation["x-approval"] == "agent",
            };
            found.insert(id.to_owned(), endpoint);
        }
    }
    found
}

/// Tên tool → có chờ người duyệt không.
fn tools(manifest: &Value) -> BTreeMap<String, bool> {
    let all = manifest["tools"].as_array().unwrap().iter();
    all.map(|tool| (tool["name"].as_str().unwrap(), tool))
        .filter(|(name, _)| of_repo(name, '.'))
        .map(|(name, tool)| {
            (name.to_owned(), tool["annotations"]["requires_approval_for_agent"] == true)
        })
        .collect()
}

/// Tool mà mọi lệnh qua MCP phải chờ người duyệt, dù ai đăng nhập, theo tên. Bớt một tool ở đây là để chương trình tự làm việc đó.
const ALWAYS_WAITING: [&str; 10] = [
    "catalog.erase_catalog_restriction_evidence",
    "catalog.lift_catalog_restriction",
    "content.erase_restriction_content",
    "content.lift_restriction",
    "content.lift_restriction_and_publish",
    "inventory.adjust_stock",
    "inventory.post_count",
    "inventory.remove_serials",
    "inventory.set_costs",
    "inventory.settle_transfer",
];

fn always_waiting(manifest: &Value) -> Vec<&str> {
    let all = manifest["tools"].as_array().unwrap().iter();
    let waiting = all.filter(|tool| tool["annotations"]["requires_approval_over_mcp"] == true);
    let mut names: Vec<&str> = waiting.map(|tool| tool["name"].as_str().unwrap()).collect();
    names.retain(|name| of_repo(name, '.'));
    names.sort_unstable();
    names
}

/// Mọi chỗ lệch, mỗi chỗ một dòng nói phải sửa gì.
fn gaps(endpoints: &BTreeMap<String, Endpoint>, tools: &BTreeMap<String, bool>) -> Vec<String> {
    let pairs = pairs();
    let mut found = Vec::new();
    for (name, waits) in tools {
        let mut same: Vec<&Endpoint> = Vec::new();
        for (_, key) in pairs.iter().filter(|(tool, _)| tool == name) {
            same.extend(endpoints.values().filter(|endpoint| endpoint.key == *key));
        }
        if same.is_empty() {
            same.extend(endpoints.get(&name.replacen('.', "_", 1)));
        }
        if same.is_empty() {
            found.push(format!(
                "`{name}`: không có endpoint cùng việc; khai nó ở `mcp-parity-pairs.txt`"
            ));
        }
        for endpoint in same.iter().filter(|endpoint| endpoint.waits_for_approval != *waits) {
            let key = &endpoint.key;
            found.push(format!("`{name}` và `{key}` không cùng chờ người duyệt lệnh của agent"));
        }
    }
    found
}

#[tokio::test]
async fn tool_cho_duyet_nhu_endpoint() {
    TestDatabase::run(async |test| {
        let endpoints = endpoints(&printed("openapi", test.url()));
        let manifest = printed("mcp-manifest", test.url());
        assert_eq!(always_waiting(&manifest), ALWAYS_WAITING);
        let mut tools = tools(&manifest);
        for module in MODULES {
            assert!(endpoints.keys().any(|id| id.starts_with(module)), "{module}");
            assert!(tools.keys().any(|name| name.starts_with(module)), "{module}");
        }
        assert_eq!(gaps(&endpoints, &tools), Vec::<String>::new());
        assert!(pairs().len() > 50, "đọc được các file khai cặp");

        // Phép kiểm bắt được thật: bỏ chờ duyệt của một tool thì nó bị nêu.
        tools.insert("catalog.lift_catalog_restriction".to_owned(), false);
        assert_eq!(gaps(&endpoints, &tools).len(), 1);
    })
    .await
    .unwrap();
}
