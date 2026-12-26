//! Mô hình dữ liệu của chuyên mục / thẻ: bảng (`Record`), kiểu vào / ra của service, event.

use autoxide_kernel::db::TenantKey;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, EventInfo};
use autoxide_kernel::http::Schema;
use autoxide_kernel::time::Timestamp;
use serde::Serialize;
use uuid::Uuid;

/// Số cấp tối đa của cây chuyên mục (gốc là cấp 1).
pub(crate) const MAX_DEPTH: usize = 5;
pub(crate) const NAME_MAX_LENGTH: usize = 200;
pub(crate) const DESCRIPTION_MAX_LENGTH: usize = 2000;
/// Số term tối đa gắn vào một mục.
pub(crate) const ENTRY_TERMS_MAX: usize = 100;
/// Số ngôn ngữ tối đa của một term (cũng là số phần tử tối đa của mỗi danh sách gửi lên khi sửa).
pub(crate) const TEXTS_MAX: usize = 20;

/// Một term. `kind` là `category` hay `tag` (`TermKind`).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term", scope = tenant)]
pub(crate) struct Term {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    /// Nút của cây tổ chức (website) sở hữu dòng; dữ liệu của cả khách mang nút gốc (`= tenant_id`). C16.
    pub org_id: Uuid,
    pub kind: String,
    /// Chuyên mục cha; chỉ chuyên mục có. Chỉ giữ ID, không foreign key.
    pub parent_id: Option<Uuid>,
    pub created_at: Timestamp,
    /// Đổi mỗi lần sửa; cũng là phiên bản (`ETag`).
    pub updated_at: Timestamp,
}

/// Tên, slug, mô tả của term trong một ngôn ngữ.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_text", scope = tenant)]
pub(crate) struct TermText {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub term_id: Uuid,
    /// Chép từ term để database giữ slug duy nhất theo (khách, loại, ngôn ngữ).
    pub kind: String,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    /// Nhãn AI của tên / mô tả trong ngôn ngữ này (`none`, `ai_assisted`, `ai_generated`; `ai_label.rs`).
    pub ai_label: String,
    /// Tên đã chuẩn hoá để tìm (`search.rs`).
    pub search_folded: String,
}

/// Cùng bảng `content_term_text`, chỉ các cột mà việc tìm theo tên cần. Chỉ đọc; ghi luôn qua [`TermText`].
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_text", scope = tenant)]
pub(crate) struct TermName {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub term_id: Uuid,
    pub kind: String,
    pub locale: String,
    pub name: String,
    pub slug: String,
    pub search_folded: String,
}

/// Mục mang term nào; `sort_order` 0 là đầu (chuyên mục chính).
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_entry_term", scope = tenant)]
pub(crate) struct EntryTerm {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub entry_id: Uuid,
    pub term_id: Uuid,
    pub sort_order: i32,
}

/// Dòng khoá của khách: đổi cây chuyên mục cập nhật / khoá dòng này trước nên chạy lần lượt.
#[derive(autoxide_kernel::db::Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "content_term_lock", scope = tenant)]
pub(crate) struct TermLock {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum TermKind {
    Category,
    Tag,
}

impl TermKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            TermKind::Category => "category",
            TermKind::Tag => "tag",
        }
    }
}

/// Term kèm các bản dịch (sắp theo ngôn ngữ).
#[derive(Debug, Clone)]
pub(crate) struct TermWithTexts {
    pub term: Term,
    pub texts: Vec<TermText>,
}

/// Một bản dịch gửi vào, chưa kiểm.
#[derive(Debug, Clone)]
pub(crate) struct TextInput {
    pub locale: String,
    pub name: String,
    pub slug: Option<String>,
    pub description: Option<String>,
    /// Nhãn AI người gọi đặt (chưa kiểm); `None`: giữ nhãn cũ, hay `ai_generated` khi bên gọi không phải người.
    pub ai_label: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewTerm {
    pub kind: TermKind,
    pub parent_id: Option<Uuid>,
    pub texts: Vec<TextInput>,
    /// Nút tổ chức (website) của term; `None`: nút duy nhất người tạo được quản lý (gốc khi toàn khách). C16.
    pub org_id: Option<Uuid>,
}

/// Sửa bản dịch: `upsert` thêm / sửa theo ngôn ngữ (trường `None` giữ nguyên khi sửa), `remove_locales` bỏ.
#[derive(Debug, Clone, Default)]
pub(crate) struct TermChanges {
    pub upsert: Vec<TextInput>,
    pub remove_locales: Vec<String>,
}

/// Phần audit giữ về một term.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub kind: String,
    pub parent_id: Option<Uuid>,
    pub names: Vec<TermNameSnapshot>,
}

/// Tên và slug của term trong một ngôn ngữ, như event kể.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermNameSnapshot {
    pub locale: String,
    pub name: String,
    pub slug: String,
    /// AI label of the texts in this language: `none`, `ai_assisted` or `ai_generated`.
    pub ai_label: String,
}

/// Payload of `content.term_created`: `after` is the new term.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermCreated(pub Change<TermSnapshot>);
impl Event for TermCreated {
    const NAME: &'static str = "content.term_created";
}

/// Payload of `content.term_updated`: the term `before` and `after` the change (names, slugs or parent).
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermUpdated(pub Change<TermSnapshot>);
impl Event for TermUpdated {
    const NAME: &'static str = "content.term_updated";
}

/// Payload of `content.term_deleted`: `before` is the deleted term.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct TermDeleted(pub Change<TermSnapshot>);
impl Event for TermDeleted {
    const NAME: &'static str = "content.term_deleted";
}

/// Terms of an entry, as events tell it.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryTermsSnapshot {
    /// Unit of the organization tree (website) it belongs to; the tenant's root for what every website shares.
    pub org_id: Uuid,
    pub entry_id: Uuid,
    /// Ids of the terms, in order (the first category is the main one).
    pub term_ids: Vec<Uuid>,
}

/// Payload of `content.entry_terms_changed`: the terms of one entry `before` and `after` they were set.
#[derive(Debug, Serialize, Schema)]
pub(crate) struct EntryTermsChanged(pub Change<EntryTermsSnapshot>);
impl Event for EntryTermsChanged {
    const NAME: &'static str = "content.entry_terms_changed";
}

/// Bộ lọc của danh sách term (REST và tool MCP); mặc định không lọc gì.
#[derive(Debug, Clone, Default)]
pub(crate) struct TermFilter {
    pub kind: Option<TermKind>,
    /// Chỉ con trực tiếp của chuyên mục này.
    pub parent_id: Option<Uuid>,
    /// Chỉ chuyên mục gốc (chuyên mục không có cha; không gồm thẻ).
    pub root: bool,
}

impl TermFilter {
    /// Bộ lọc tự mâu thuẫn thì báo lỗi thay vì trả danh sách rỗng khó hiểu.
    pub(crate) fn check(&self) -> Result<(), Error> {
        if !self.root {
            return Ok(());
        }
        let mut problems = Vec::new();
        if self.parent_id.is_some() {
            problems.push(FieldError::new(
                "root",
                "conflict",
                "cannot be combined with `parent_id`",
            ));
        }
        if self.kind == Some(TermKind::Tag) {
            problems.push(FieldError::new("root", "conflict", "applies to categories only"));
        }
        if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
    }
}

pub(crate) fn events() -> Vec<EventInfo> {
    vec![
        EventInfo::of::<TermCreated>("A category or tag was created.").about_unit(),
        EventInfo::of::<TermUpdated>("A category or tag was changed or moved.").about_unit(),
        EventInfo::of::<TermDeleted>("A category or tag was deleted.").about_unit(),
        EventInfo::of::<EntryTermsChanged>("The categories and tags of a post or page were set.")
            .about_unit(),
    ]
}
