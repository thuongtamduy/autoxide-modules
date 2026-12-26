//! Tool MCP đi cùng endpoint của nó, ở mọi module của repo: đọc tài liệu OpenAPI và danh sách tool của chính chương trình `axm`.
//!
//! - endpoint nhận `If-Match` thì tool nhận `version`: thiếu thì agent ghi đè lên thay đổi của người khác mà không có cách nào nói đã đọc bản nào;
//! - endpoint chờ người duyệt lệnh của agent thì tool cũng chờ, và ngược lại.
//!
//! Core có luật này (`mcp-parity`) nhưng `cargo autoxide check` không chạy nó cho module ngoài repo core.

// A file under `tests/` is test code: a failure must stop at once and say where.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

use autoxide_testkit::TestDatabase;
use serde_json::Value;

const MODULES: [&str; 8] =
    ["catalog", "content", "customers", "engage", "inventory", "menus", "moderation", "orders"];

/// Tool mang tên khác endpoint cùng việc: `<tool>`, `<operationId>`. Tool trùng tên (`content.get_entry` ↔ `content_get_entry`) thì không ghi ở đây.
/// Một tool làm việc của hai endpoint thì có hai dòng.
const PAIRS: &[(&str, &str)] = &[
    ("catalog.check_product_sale", "catalog_get_sale_readiness"),
    ("catalog.draft_product_document", "catalog_create_document"),
    ("catalog.get_sale_law", "catalog_get_law_pack"),
    ("catalog.list_product_documents", "catalog_list_documents"),
    ("catalog.plan_price", "catalog_change_prices"),
    ("catalog.set_attributes", "catalog_set_product_attributes"),
    ("catalog.set_attributes", "catalog_set_variant_attributes"),
    ("catalog.set_variant_measures", "catalog_update_variant"),
    ("catalog.stop_price_plan", "catalog_stop_price_plans"),
    ("catalog.suggest_product_groups", "catalog_suggest_groups"),
    ("content.archive", "content_archive_entry"),
    ("content.create_draft", "content_create_entry"),
    ("content.find_redirect", "content_list_redirects"),
    ("content.get_ai_label", "content_get_ai"),
    ("content.publish", "content_publish_entry"),
    ("content.rename_placement", "content_update_placement"),
    ("content.schedule_entry", "content_create_schedule"),
    ("content.set_ai_label", "content_set_ai"),
    ("content.unarchive", "content_unarchive_entry"),
    ("content.unpublish", "content_unpublish_entry"),
    ("engage.block_newsletter_address", "engage_block_address"),
    ("engage.cancel_newsletter_campaign", "engage_cancel_campaign"),
    ("engage.create_newsletter_campaign", "engage_create_campaign"),
    ("engage.create_newsletter_list", "engage_create_list"),
    ("engage.delete_form_submission", "engage_delete_submission"),
    ("engage.delete_newsletter_campaign", "engage_delete_campaign"),
    ("engage.delete_newsletter_list", "engage_delete_list"),
    ("engage.delete_newsletter_subscriber", "engage_delete_subscriber"),
    ("engage.find_newsletter_subscribers", "engage_list_subscribers"),
    ("engage.get_form_submission", "engage_get_submission"),
    ("engage.get_newsletter_campaign", "engage_get_campaign"),
    ("engage.get_newsletter_list", "engage_get_list"),
    ("engage.get_newsletter_readiness", "engage_sending_readiness"),
    ("engage.lift_comment_block", "engage_lift_block"),
    ("engage.list_comment_actions", "engage_list_actions"),
    ("engage.list_comment_blocks", "engage_list_blocks"),
    ("engage.list_comment_reports", "engage_list_reports"),
    ("engage.list_comment_threads", "engage_list_threads"),
    ("engage.list_form_submissions", "engage_list_submissions"),
    ("engage.list_newsletter_blocked", "engage_list_blocked"),
    ("engage.list_newsletter_campaigns", "engage_list_campaigns"),
    ("engage.list_newsletter_consents", "engage_list_consents"),
    ("engage.list_newsletter_lists", "engage_list_lists"),
    ("engage.pause_newsletter_campaign", "engage_pause_campaign"),
    ("engage.preview_newsletter_campaign", "engage_preview_campaign"),
    ("engage.record_newsletter_refusal", "engage_record_refusal"),
    ("engage.request_comment_takedown", "engage_request_takedown"),
    ("engage.resume_newsletter_campaign", "engage_resume_campaign"),
    ("engage.send_newsletter_campaign", "engage_send_campaign"),
    ("engage.send_newsletter_campaign", "engage_schedule_campaign"),
    ("engage.set_form_submission_status", "engage_update_submission"),
    ("engage.set_post_comments_closed", "engage_change_thread"),
    ("engage.test_newsletter_campaign", "engage_test_campaign"),
    ("engage.unblock_newsletter_address", "engage_unblock_address"),
    ("engage.update_newsletter_campaign", "engage_update_campaign"),
    ("engage.update_newsletter_list", "engage_update_list"),
    ("menus.add_menu_item", "menus_create_item"),
    ("menus.delete_menu_item", "menus_delete_item"),
    ("menus.replace_menu_items", "menus_reorder_items"),
    ("menus.update_menu_item", "menus_update_item"),
    ("moderation.dismiss_review_item", "moderation_dismiss_item"),
    ("moderation.get_ai_settings", "moderation_get_ai"),
    ("moderation.get_review_item", "moderation_get_item"),
    ("moderation.list_default_keywords", "moderation_list_defaults"),
    ("moderation.list_review_items", "moderation_list_items"),
    ("moderation.reopen_review_item", "moderation_reopen_item"),
    ("moderation.switch_default_keyword", "moderation_switch_default"),
];

struct Endpoint {
    takes_if_match: bool,
    waits_for_approval: bool,
}

struct Tool {
    takes_version: bool,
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

fn endpoints(document: &Value) -> BTreeMap<String, Endpoint> {
    let paths = document["paths"].as_object().unwrap();
    let operations = paths.values().flat_map(|path| path.as_object().unwrap().values());
    operations
        .filter_map(|operation| Some((operation["operationId"].as_str()?, operation)))
        .filter(|(id, _)| of_repo(id, '_'))
        .map(|(id, operation)| {
            let parameters = operation["parameters"].as_array();
            let endpoint = Endpoint {
                takes_if_match: parameters
                    .is_some_and(|all| all.iter().any(|one| one["name"] == "If-Match")),
                waits_for_approval: operation["x-approval"] == "agent",
            };
            (id.to_owned(), endpoint)
        })
        .collect()
}

fn tools(manifest: &Value) -> BTreeMap<String, Tool> {
    let all = manifest["tools"].as_array().unwrap().iter();
    all.map(|tool| (tool["name"].as_str().unwrap(), tool))
        .filter(|(name, _)| of_repo(name, '.'))
        .map(|(name, tool)| {
            let found = Tool {
                takes_version: tool["input_schema"]["properties"]["version"].is_object(),
                waits_for_approval: tool["annotations"]["requires_approval_for_agent"] == true,
            };
            (name.to_owned(), found)
        })
        .collect()
}

/// Mọi chỗ lệch, mỗi chỗ một dòng nói phải sửa gì.
fn gaps(endpoints: &BTreeMap<String, Endpoint>, tools: &BTreeMap<String, Tool>) -> Vec<String> {
    let mut found = Vec::new();
    for (name, tool) in tools {
        let same_name = name.replacen('.', "_", 1);
        let mut ids: Vec<&str> =
            PAIRS.iter().filter(|(tool, _)| tool == name).map(|(_, id)| *id).collect();
        if ids.is_empty() {
            ids.push(&same_name);
        }
        for id in ids {
            let Some(endpoint) = endpoints.get(id) else {
                found.push(format!(
                    "`{name}`: không có endpoint `{id}`; khai endpoint cùng việc ở `PAIRS`"
                ));
                continue;
            };
            if endpoint.takes_if_match && !tool.takes_version {
                found.push(format!("`{name}` phải nhận `version`: `{id}` nhận `If-Match`"));
            }
            if endpoint.waits_for_approval != tool.waits_for_approval {
                found.push(format!("`{name}` và `{id}` không cùng chờ người duyệt lệnh của agent"));
            }
        }
    }
    found
}

#[tokio::test]
async fn tool_nhan_phien_ban_va_cho_duyet_nhu_endpoint() {
    TestDatabase::run(async |test| {
        let endpoints = endpoints(&printed("openapi", test.url()));
        let mut tools = tools(&printed("mcp-manifest", test.url()));
        for module in MODULES {
            assert!(endpoints.keys().any(|id| id.starts_with(module)), "{module}");
            assert!(tools.keys().any(|name| name.starts_with(module)), "{module}");
        }
        assert_eq!(gaps(&endpoints, &tools), Vec::<String>::new());
        // Dòng khai tay không còn tool nào thì xoá.
        let declared = PAIRS.iter().map(|(tool, _)| *tool);
        let gone: BTreeSet<&str> = declared.filter(|tool| !tools.contains_key(*tool)).collect();
        assert_eq!(gone, BTreeSet::new());

        // Phép kiểm bắt được thật: bỏ `version` và bỏ chờ duyệt của một tool thì cả hai bị nêu.
        let lift = tools.get_mut("catalog.lift_catalog_restriction").unwrap();
        *lift = Tool { takes_version: false, waits_for_approval: false };
        assert_eq!(gaps(&endpoints, &tools).len(), 2);
    })
    .await
    .unwrap();
}
