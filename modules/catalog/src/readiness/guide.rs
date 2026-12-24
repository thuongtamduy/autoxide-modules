//! Lời giải thích và cách sửa cho từng kiểu thiếu, theo ngôn ngữ (`guide.json`). Là dữ liệu: sửa câu chữ không đụng code.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use autoxide_kernel::error::Error;
use serde::Deserialize;

use crate::rules::pack::Names;

const GUIDE: &str = include_str!("guide.json");

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Guide {
    pub problem: Names,
    pub fix: Names,
}

pub(crate) type Guides = BTreeMap<String, Guide>;

/// Các khoá phải có: `phần:mã` của mọi điều kiện (`report.rs`).
const KEYS: [&str; 17] = [
    "variants:required",
    "variants.price:required",
    "variants.price.tax_included:required",
    "variants.components:required",
    "variants.components:not_on_sale",
    "variants.digital_files:required",
    "translations:ai_review",
    "attributes:required",
    "images:required",
    "documents:required",
    "documents:expired",
    "documents:unconfirmed",
    "category_ids:label_group",
    "category_ids:subgroup",
    "sale:prohibited",
    "sale:prohibited_online",
    "other",
];

pub(crate) fn all() -> Result<&'static Guides, Error> {
    static READ: OnceLock<Result<Guides, String>> = OnceLock::new();
    let read = READ.get_or_init(|| {
        let guides: Guides = serde_json::from_str(GUIDE).map_err(|error| error.to_string())?;
        let whole = |names: &Names| ["vi", "en"].iter().all(|locale| names.contains_key(*locale));
        let missing = KEYS.iter().find(|key| {
            guides.get(**key).is_none_or(|one| !whole(&one.problem) || !whole(&one.fix))
        });
        missing.map_or(Ok(guides.clone()), |key| Err(format!("guide.json: `{key}`")))
    });
    read.as_ref().map_err(|problem| Error::internal(format!("the sale guide is broken: {problem}")))
}

/// Lời cho trường `field` với mã `code`; điều kiện chưa có lời riêng thì lấy lời chung.
pub(crate) fn of(field: &str, code: &str) -> Result<&'static Guide, Error> {
    let guides = all()?;
    // `attributes.xuat-xu` → `attributes`; các trường khác giữ nguyên.
    let part = match field.split_once('.') {
        Some((part @ ("attributes" | "documents"), _)) => part,
        _ => field,
    };
    // Thứ có cột riêng (`variants_label.rs`) có lời riêng.
    let own = guides.get(&format!("{field}:{code}"));
    let found =
        own.or_else(|| guides.get(&format!("{part}:{code}"))).or_else(|| guides.get("other"));
    found.ok_or_else(|| Error::internal("the sale guide has no general entry"))
}
