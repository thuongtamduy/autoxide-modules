//! Chuyên mục (`category`, có cha) và thẻ (`tag`, phẳng): tên / slug / mô tả theo ngôn ngữ, và việc gắn vào mục.
//!
//! Luật nằm ở đây; `terms_http.rs` và tool MCP chỉ gọi vào. Quyết định:
//! - Xoá term đang gắn: gỡ liên kết khỏi mọi mục rồi xoá (không báo lỗi — bài viết không mất gì). Chuyên mục còn
//!   chuyên mục con thì không xoá được (`content.term_has_children`): xoá nhầm cả nhánh là mất nhiều hơn người dùng
//!   định.
//! - Tên / mô tả mang nhãn AI theo từng ngôn ngữ (`ai_label.rs`), hiện ngay trên website như chính chúng.
//! - Chỉ nhận ngôn ngữ khách đang bật, như bài viết; chữ đã có ở ngôn ngữ sau đó bị tắt thì vẫn sửa, gửi lại, bỏ được
//!   ([`TermService::update`]).
//! - Cây chuyên mục tối đa [`MAX_DEPTH`] cấp; đổi cây chạy lần lượt qua một dòng khoá mỗi khách.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::addresses::AddressBook;
use crate::canonical::Websites;
use crate::entity::EntryListing;
use crate::permissions::{CONTENT_MANAGE, CONTENT_READ};
use crate::redirects_auto::Writer;
use crate::scope;
use crate::service::not_found as entry_not_found;
use crate::terms_check::{check_count, check_texts};
pub(crate) use crate::terms_model::*;
use crate::terms_moved;
pub(crate) use crate::terms_read::{children_of_categories, terms_in_locale};
use crate::terms_seo;
use crate::terms_write::{NewRow, ensure_enabled, load_in, snapshot};

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<autoxide_kernel::db::Col<Term, Uuid>> = None;

pub(crate) fn term_subject(id: Uuid) -> Option<String> {
    Some(format!("content.term:{id}"))
}

pub(crate) struct TermService {
    outbox: Outbox,
    book: AddressBook,
    /// Địa chỉ các website: đổi slug thì địa chỉ cũ chuyển hướng, canonical trỏ chính trang đi theo.
    websites: Arc<Websites>,
}

impl TermService {
    pub(crate) fn new(outbox: Outbox, book: AddressBook) -> Self {
        let websites = Arc::new(Websites::unset(book.clone()));
        TermService { outbox, book, websites }
    }

    pub(crate) fn with_websites(mut self, websites: Arc<Websites>) -> Self {
        self.websites = websites;
        self
    }

    pub(crate) fn outbox(&self) -> &Outbox {
        &self.outbox
    }

    pub(crate) fn book(&self) -> &AddressBook {
        &self.book
    }

    pub(crate) fn websites(&self) -> &Websites {
        &self.websites
    }

    /// Tạo term. Chuyên mục có thể có cha (kiểm cấp tối đa); thẻ không. Slug trùng: `content.term_slug_taken`. Ngôn ngữ
    /// khách chưa bật: `content.locale_not_allowed`.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewTerm,
    ) -> Result<TermWithTexts, Error> {
        let mut problems = Vec::new();
        check_count(input.texts.len(), "translations", &mut problems);
        if input.texts.is_empty() {
            problems.push(FieldError::new(
                "translations",
                "required",
                "needs at least one language",
            ));
        }
        let texts = check_texts(&input.texts, &mut problems);
        if input.kind == TermKind::Tag && input.parent_id.is_some() {
            problems.push(FieldError::new(
                "parent_id",
                "not_allowed",
                "tags are flat; only categories have a parent",
            ));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        ensure_enabled(&self.book.locales().for_tenant(tenant).await?, &texts, &[])?;
        let org = scope::unit_for_new(tenant, principal, &CONTENT_MANAGE, input.org_id).await?;
        let term = NewRow { kind: input.kind, parent: input.parent_id, org };
        // Mỗi ngôn ngữ một slug: hai lệnh ghi chúng ngược thứ tự thì chờ nhau, database huỷ một bên và bên đó chạy lại.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let texts = texts.clone();
            let created = self.create_in(&transaction, tenant, principal, term, texts).await?;
            transaction.commit().await?;
            Ok(created)
        };
        let created = tenant.db().write_with_retry(attempt).await?;
        tracing::info!(term_id = %created.term.id, kind = %created.term.kind, "content term created");
        Ok(created)
    }

    /// Một trang term, theo id (UUIDv7 = thứ tự tạo), lọc theo `filter`. Index khớp từng bộ lọc; chuyên mục gốc đi theo
    /// index một phần `content_term_root_idx` (m0022).
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &TermFilter,
        page: &PageRequest,
    ) -> Result<Page<TermWithTexts>, Error> {
        filter.check()?;
        // Phạm vi `content.read` (nút + nhánh của người gọi): index `(tenant_id, org_id, id)`.
        let scope = principal.scope(&CONTENT_READ, Term::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Term>().filter(scope);
        // Lọc gốc chỉ lấy chuyên mục: thẻ cũng không có cha nhưng không nằm trong cây.
        let kind = if filter.root { Some(TermKind::Category) } else { filter.kind };
        if let Some(kind) = kind {
            find = find.filter(Term::KIND.eq(kind.as_str().to_owned()));
        }
        if filter.root {
            find = find.filter(Term::PARENT_ID.is_null());
        } else if let Some(parent_id) = filter.parent_id {
            find = find.filter(Term::PARENT_ID.eq(Some(parent_id)));
        }
        let terms = find.page(Term::ID, page).await?;
        let ids: Vec<Uuid> = terms.data.iter().map(|term| term.id).collect();
        let mut texts = texts_of(tenant, &ids, false).await?;
        Ok(terms.map(|term| {
            let texts = texts.remove(&term.id).unwrap_or_default();
            TermWithTexts { term, texts }
        }))
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<TermWithTexts, Error> {
        let read = tenant.db().read();
        let term = read
            .find::<Term>()
            .filter(Term::ID.eq(id))
            .one()
            .await?
            .ok_or_else(|| term_not_found(id))?;
        scope::read(principal, &read, &CONTENT_READ, term.org_id, || term_not_found(id)).await?;
        let texts = texts_of(tenant, &[id], false).await?.remove(&id).unwrap_or_default();
        Ok(TermWithTexts { term, texts })
    }

    /// Thêm / sửa / bỏ bản dịch của term. `expected`: phiên bản đọc được (`If-Match`). THÊM một ngôn ngữ khách chưa bật:
    /// `content.locale_not_allowed`; ngôn ngữ term đã có thì nhận cả khi khách vừa tắt nó (như bài viết đã có), để giao diện
    /// gửi lại cả danh sách khi sửa ngôn ngữ khác không bị hỏng.
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: TermChanges,
        expected: Option<Timestamp>,
    ) -> Result<TermWithTexts, Error> {
        let locales = self.book.locales().for_tenant(tenant).await?;
        let addresses = self.websites.load(tenant).await?;
        // Hai term trao slug cho nhau (a → b, b → a): mỗi lệnh chờ slug mà lệnh kia vừa bỏ nhưng chưa commit. PostgreSQL huỷ
        // một bên (deadlock); bên đó chạy lại, thấy kết quả của bên kia. Không sắp thứ tự khoá trước được: slug là khoá của
        // index duy nhất, lệnh này không biết term nào đang giữ nó.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let after = self
                .update_in(
                    &transaction,
                    tenant,
                    principal,
                    id,
                    changes.clone(),
                    expected,
                    (&locales, &addresses),
                )
                .await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Đổi cha của chuyên mục (`None`: lên gốc). Chặn vòng và quá [`MAX_DEPTH`] cấp.
    pub(crate) async fn move_term(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<TermWithTexts, Error> {
        let transaction = tenant.db().begin_write().await?;
        let after = self.move_in(&transaction, tenant, principal, id, parent, expected).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá term: gỡ khỏi mọi mục rồi xoá. Chuyên mục còn con: `content.term_has_children`.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(), Error> {
        let addresses = self.websites.load(tenant).await?;
        // Thử lại khi kẹt khoá: gắn term cho nhiều bài trong một transaction (nhập file) giữ khoá của nhiều dòng cùng lúc.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            lock_tree(&transaction, tenant).await?;
            let before = load_in(&transaction, id).await?;
            scope::write(principal, &transaction, &CONTENT_MANAGE, before.term.org_id, || {
                term_not_found(id)
            })
            .await?;
            let children =
                transaction.find::<Term>().filter(Term::PARENT_ID.eq(Some(id))).count().await?;
            if children > 0 {
                return Err(Error::conflict(
                    "content.term_has_children",
                    "The category still has {count} subcategories; move or delete them first.",
                )
                .with_param("count", children));
            }
            let live = terms_moved::live_locales(&transaction, id, &before.texts).await?;
            // Xoá dòng term trước: dòng này giữ khoá, nên `set_entry_terms` đang chạy (khoá chia sẻ trên term) phải chờ.
            transaction.delete::<Term>().filter(Term::ID.eq(id)).exec().await?;
            transaction.delete::<TermText>().filter(TermText::TERM_ID.eq(id)).exec().await?;
            terms_seo::drop_in(&transaction, id, None).await?;
            transaction.delete::<EntryTerm>().filter(EntryTerm::TERM_ID.eq(id)).exec().await?;
            let writer =
                Writer { outbox: &self.outbox, tenant, principal, mounts: addresses.mounts() };
            terms_moved::taken_down(&transaction, &writer, &before.term, &before.texts, &live)
                .await?;
            let event = TermDeleted(Change::deleted(snapshot(&before)));
            self.outbox
                .record(
                    &transaction,
                    tenant,
                    modules_common::caller::actor(principal),
                    term_subject(id),
                    &event,
                )
                .await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Term của mục `entry_id`, theo thứ tự gắn.
    pub(crate) async fn entry_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
    ) -> Result<Vec<TermWithTexts>, Error> {
        // Danh sách này được đọc rồi sửa và đặt lại cả (PUT): đọc bản mới nhất, không đọc bản có thể chậm.
        let read = tenant.db().read_latest();
        let entry = read
            .find::<EntryListing>()
            .filter(EntryListing::ID.eq(entry_id))
            .one()
            .await?
            .ok_or_else(|| entry_not_found(entry_id))?;
        scope::read(principal, &read, &CONTENT_READ, entry.org_id, || entry_not_found(entry_id))
            .await?;
        let links = read
            .find::<EntryTerm>()
            .filter(EntryTerm::ENTRY_ID.eq(entry_id))
            .order_asc(EntryTerm::SORT_ORDER)
            .all()
            .await?;
        let ids: Vec<Uuid> = links.iter().map(|link| link.term_id).collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut terms: HashMap<Uuid, Term> = read
            .find::<Term>()
            .filter(Term::ID.is_in(ids.clone()))
            .all()
            .await?
            .into_iter()
            .map(|term| (term.id, term))
            .collect();
        let mut texts = texts_of(tenant, &ids, true).await?;
        Ok(ids
            .into_iter()
            .filter_map(|id| {
                let term = terms.remove(&id)?;
                Some(TermWithTexts { term, texts: texts.remove(&id).unwrap_or_default() })
            })
            .collect())
    }

    /// Đặt term của mục (thay hẳn). Thứ tự trong `term_ids` là thứ tự gắn; chuyên mục đầu là chuyên mục chính.
    /// Hiện ngay trên bản đã đăng, nên mục đang đăng cần thêm `content.publish`. `expected` (`If-Match`): phiên bản
    /// của mục; trả kèm phiên bản mới của mục.
    pub(crate) async fn set_entry_terms(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        entry_id: Uuid,
        term_ids: Vec<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<(Vec<TermWithTexts>, Timestamp), Error> {
        let mut problems = Vec::new();
        if term_ids.len() > ENTRY_TERMS_MAX {
            problems.push(
                FieldError::new("term_ids", "length", "at most {max} terms per entry")
                    .with_param("max", ENTRY_TERMS_MAX),
            );
        }
        let unique: HashSet<&Uuid> = term_ids.iter().collect();
        if unique.len() != term_ids.len() {
            problems.push(FieldError::new("term_ids", "duplicate", "lists the same term twice"));
        }
        if !problems.is_empty() {
            return Err(Error::validation(problems));
        }
        let transaction = tenant.db().begin_write().await?;
        let (mut found, version) = self
            .set_entry_terms_in(&transaction, tenant, principal, entry_id, &term_ids, expected)
            .await?;
        // Đọc bản dịch để trả về TRƯỚC khi commit: danh sách khớp đúng phiên bản trả kèm, và không có bước nào hỏng
        // được sau khi đã ghi (đọc lại qua `entry_terms` sẽ đòi `content.read`, quyền mà lệnh ghi không cần).
        let mut texts: HashMap<Uuid, Vec<TermText>> = HashMap::new();
        if !term_ids.is_empty() {
            let rows = transaction
                .find::<TermText>()
                .filter(TermText::TERM_ID.is_in(term_ids.clone()))
                .order_asc(TermText::LOCALE)
                .all()
                .await?;
            for row in rows {
                texts.entry(row.term_id).or_default().push(row);
            }
        }
        transaction.commit().await?;
        let terms = term_ids
            .iter()
            .filter_map(|id| {
                let term = found.remove(id)?;
                Some(TermWithTexts { term, texts: texts.remove(id).unwrap_or_default() })
            })
            .collect();
        Ok((terms, version))
    }
}

/// Gỡ mọi term khỏi mục `entry_id` — gọi trong transaction xoá mục, để không còn dòng nối mồ côi.
pub(crate) async fn unlink_entry(transaction: &TenantTx, entry_id: Uuid) -> Result<(), Error> {
    transaction.delete::<EntryTerm>().filter(EntryTerm::ENTRY_ID.eq(entry_id)).exec().await?;
    Ok(())
}

/// Khoá cây term của khách: đảm bảo dòng khoá có rồi giữ khoá hàng tới hết transaction (Postgres `FOR UPDATE`;
/// SQLite ghi tuần tự sẵn).
pub(crate) async fn lock_tree(transaction: &TenantTx, tenant: &TenantContext) -> Result<(), Error> {
    let lock = TermLock { id: Uuid::now_v7(), tenant_id: TenantKey::new(tenant.id()) };
    transaction.insert(lock).on_conflict_do_nothing([TermLock::TENANT_ID.key()]).exec().await?;
    transaction.find::<TermLock>().for_update().one().await?;
    Ok(())
}

/// Bản dịch của các term `ids`, gom theo term, sắp theo ngôn ngữ.
pub(crate) async fn texts_of(
    tenant: &TenantContext,
    ids: &[Uuid],
    latest: bool,
) -> Result<HashMap<Uuid, Vec<TermText>>, Error> {
    let mut grouped: HashMap<Uuid, Vec<TermText>> = HashMap::new();
    if ids.is_empty() {
        return Ok(grouped);
    }
    let db = tenant.db();
    // `read()` và `read_latest()` trả hai kiểu khác nhau nên mỗi nhánh tự dựng truy vấn.
    let rows = if latest {
        db.read_latest()
            .find::<TermText>()
            .filter(TermText::TERM_ID.is_in(ids.to_vec()))
            .all()
            .await?
    } else {
        db.read().find::<TermText>().filter(TermText::TERM_ID.is_in(ids.to_vec())).all().await?
    };
    for row in rows {
        grouped.entry(row.term_id).or_default().push(row);
    }
    for texts in grouped.values_mut() {
        texts.sort_by(|a, b| a.locale.cmp(&b.locale));
    }
    Ok(grouped)
}

pub(crate) fn term_not_found(id: Uuid) -> Error {
    Error::not_found("content.term_not_found", "There is no category or tag `{id}`.")
        .with_param("id", id)
}
