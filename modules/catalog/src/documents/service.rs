//! Thêm, sửa, xác nhận, thôi dùng giấy tờ. Luật nằm ở đây; `http.rs` và tool MCP chỉ gọi vào.
//!
//! Thứ tự khoá: giấy tờ → sản phẩm. Lệnh mở bán khoá sản phẩm rồi mới giữ giấy tờ, nên hai lệnh có thể chờ vòng nhau: PostgreSQL huỷ một
//! bên và `write_with_retry` chạy lại bên đó.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::db::{AcceptedBy, Col, Cond, Executor, Queries, Tenant, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version;
use modules_common::scope::Unit;
use uuid::Uuid;

use super::entity::{Document, DocumentProduct};
use super::events::{DocumentCreated, DocumentDeleted, DocumentSnapshot, DocumentUpdated};
use super::files::queue_release;
use crate::categories::fail_if;
use crate::entity::Product;
use crate::images::ProductImages;
use crate::permissions::{CATALOG_DOCUMENTS_READ, CATALOG_DOCUMENTS_WRITE};
use crate::products::Status;
use crate::products_edit::Patch;
use crate::readiness::{answers_for_it, job::recheck_soon, require_person};
use crate::rules::applied::{check_day, today};
use crate::rules::pack;
use crate::{options, scope, text};

/// Số sản phẩm tối đa của một giấy tờ.
const PRODUCTS_MAX: usize = 500;
const KIND_MAX: usize = 60;
const NUMBER_MAX: usize = 100;
const ISSUER_MAX: usize = 200;
const NOTE_MAX: usize = 1000;

/// Gỡ các sản phẩm `ids` bị xoá hẳn khỏi mọi giấy tờ. Chúng chưa từng được bán nên không giấy nào phải giữ chúng làm bằng chứng.
pub(crate) async fn erase_products(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    let of_products = DocumentProduct::PRODUCT_ID.is_in(ids.to_vec());
    transaction.delete::<DocumentProduct>().filter(of_products).exec().await?;
    Ok(())
}

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<Document, Uuid>> = None;

/// Giấy tờ kèm ID các sản phẩm nó dùng cho.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DocumentFull {
    pub row: Document,
    pub product_ids: Vec<Uuid>,
}

impl DocumentFull {
    fn snapshot(&self) -> DocumentSnapshot {
        DocumentSnapshot {
            org_id: self.row.org_id,
            kind: self.row.kind.clone(),
            issued_on: self.row.issued_on,
            expires_on: self.row.expires_on,
            whole_unit: self.row.whole_unit,
            confirmed: self.row.confirmed_at.is_some(),
            withdrawn_on: self.row.withdrawn_on,
            product_count: self.product_ids.len(),
        }
    }
}

/// Giấy tờ mới, chưa kiểm.
#[derive(Debug, Clone, Default)]
pub(crate) struct NewDocument {
    pub org_id: Option<Uuid>,
    pub kind: String,
    pub number: String,
    pub issuer: String,
    pub holder: String,
    pub issued_on: Option<Date>,
    pub expires_on: Option<Date>,
    pub whole_unit: bool,
    pub product_ids: Vec<Uuid>,
    pub file_id: Option<Uuid>,
    pub note: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentEdits {
    pub number: Option<String>,
    pub issuer: Option<String>,
    pub holder: Option<String>,
    pub issued_on: Patch<Date>,
    pub expires_on: Patch<Date>,
    pub file_id: Patch<Uuid>,
    pub note: Option<String>,
    pub add_product_ids: Vec<Uuid>,
    pub remove_product_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct DocumentFilter {
    pub org_id: Option<Uuid>,
    pub product_id: Option<Uuid>,
    pub kind: Option<String>,
    /// Hết hạn trước hay đúng ngày này, tính cả tờ đã hết hạn.
    pub expires_by: Option<Date>,
    pub confirmed: Option<bool>,
}

pub(crate) struct DocumentService {
    outbox: Outbox,
    jobs: JobQueue,
    pub(super) files: ProductImages,
}

impl DocumentService {
    pub(crate) fn new(outbox: Outbox, jobs: JobQueue, files: ProductImages) -> Self {
        DocumentService { outbox, jobs, files }
    }

    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &DocumentFilter,
        page: &PageRequest,
    ) -> Result<Page<DocumentFull>, Error> {
        let scope = principal.scope(&CATALOG_DOCUMENTS_READ, Document::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Document>().filter(scope);
        if let Some(org) = filter.org_id {
            find = find.filter(Document::ORG_ID.eq(org));
        }
        if let Some(kind) = &filter.kind {
            find = find.filter(Document::KIND.eq(kind.clone()));
        }
        if let Some(day) = filter.expires_by {
            find = find.filter(Document::EXPIRES_ON.lte(Some(day)));
        }
        if let Some(confirmed) = filter.confirmed {
            let known = Document::CONFIRMED_AT.is_not_null();
            find = find.filter(if confirmed { known } else { Document::CONFIRMED_AT.is_null() });
        }
        if let Some(product) = filter.product_id {
            let linked = read.sub(DocumentProduct::DOCUMENT_ID);
            let linked = linked.filter(DocumentProduct::PRODUCT_ID.eq(product));
            find = find.filter(Document::ID.in_sub(linked));
        }
        let page = find.page(Document::ID, page).await?;
        let mut links = links_of(&read, page.data.iter().map(|row| row.id)).await?;
        let data = page.data.into_iter().map(|row| DocumentFull {
            product_ids: links.remove(&row.id).unwrap_or_default(),
            row,
        });
        Ok(Page { data: data.collect(), pagination: page.pagination })
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<DocumentFull, Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<Document>().filter(Document::ID.eq(id)).one().await?;
        let row = found.ok_or_else(|| not_found(id))?;
        let target = scope::target(row.org_id);
        let allowed = principal.require_at(&read, &CATALOG_DOCUMENTS_READ, target).await;
        allowed
            .map_err(|error| if scope::is_scope_error(&error) { not_found(id) } else { error })?;
        let product_ids = links_of(&read, [id]).await?.remove(&id).unwrap_or_default();
        Ok(DocumentFull { row, product_ids })
    }

    /// Thêm giấy tờ. Một người thêm thì coi như đã xác nhận; bên khác thêm thì chờ một người xác nhận.
    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        new: NewDocument,
    ) -> Result<DocumentFull, Error> {
        let mut problems = Vec::new();
        let kind = options::code("kind", Some(new.kind), &BTreeMap::new(), KIND_MAX, &mut problems);
        let known = pack::law()?.document_kind(&kind);
        // Giấy của một mặt hàng mà khai là chung thì cả cửa hàng qua được điều kiện bằng một tờ.
        if new.whole_unit && known.is_some_and(|known| !known.of_business) {
            problems.push(FieldError::new(
                "whole_unit",
                "not_allowed",
                "must be `false`: a document of this kind covers only the products named in it",
            ));
        }
        if new.whole_unit && !new.product_ids.is_empty() {
            problems.push(FieldError::new(
                "product_ids",
                "not_allowed",
                "must be empty when `whole_unit` is `true`",
            ));
        }
        let number = text::line("number", &new.number, 1, NUMBER_MAX, &mut problems);
        let issuer = text::line("issuer", &new.issuer, 1, ISSUER_MAX, &mut problems);
        let holder = check_holder(&kind, &new.holder, &mut problems)?;
        let note = text::paragraphs("note", &new.note, NOTE_MAX, &mut problems);
        check_dates(&kind, new.issued_on, new.expires_on, &mut problems)?;
        fail_if(problems)?;
        let read = tenant.db().read_latest();
        let org = match new.org_id {
            Some(org) => org,
            None => principal.default_unit(&read, &CATALOG_DOCUMENTS_WRITE).await?.as_uuid(),
        };
        // Kiểm sớm trước khi chạm `files`; kiểm lại trong transaction.
        principal.require_at(&read, &CATALOG_DOCUMENTS_WRITE, scope::target(org)).await?;
        let now = Timestamp::now();
        let row = Document {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            kind,
            number,
            issuer,
            holder,
            issued_on: new.issued_on,
            expires_on: new.expires_on,
            whole_unit: new.whole_unit,
            file_id: new.file_id,
            note,
            confirmed_at: answers_for_it(principal).then_some(now),
            withdrawn_on: None,
            created_at: now,
            updated_at: now,
        };
        if let Some(file) = new.file_id {
            self.check_file(tenant, principal, file).await?;
            self.attach_file(tenant, principal, row.id, file).await?;
        }
        let attempt = || self.insert(tenant, principal, &row, &new.product_ids);
        let created = tenant.db().write_with_retry(attempt).await;
        if created.is_err()
            && let Some(file) = new.file_id
        {
            self.release(tenant, modules_common::caller::actor(principal), row.id, &[file]).await;
        }
        created
    }

    async fn insert(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        row: &Document,
        product_ids: &[Uuid],
    ) -> Result<DocumentFull, Error> {
        let transaction = tenant.db().begin_write().await?;
        let target = scope::target(row.org_id);
        principal.require_write_at(&transaction, &CATALOG_DOCUMENTS_WRITE, target).await?;
        transaction.insert(row.clone()).exec().await?;
        let mut full = DocumentFull { row: row.clone(), product_ids: Vec::new() };
        link(&transaction, tenant, &mut full, product_ids).await?;
        let event = DocumentCreated(Change::created(full.snapshot()));
        self.record(&transaction, tenant, principal, row.id, &event).await?;
        // Đủ giấy rồi thì cảnh báo của các sản phẩm đó hết.
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await?;
        Ok(full)
    }

    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        edits: DocumentEdits,
        expected: Option<Timestamp>,
    ) -> Result<DocumentFull, Error> {
        // File mới của giấy tờ này, do người gọi tải lên hay được xem.
        let mut fresh = None;
        if let Some(Some(file)) = edits.file_id {
            let read = tenant.db().read_latest();
            let found = read.find::<Document>().filter(Document::ID.eq(id)).one().await?;
            let row = found.ok_or_else(|| not_found(id))?;
            may_write(&read, principal, &CATALOG_DOCUMENTS_WRITE, &row, false).await?;
            if row.file_id != Some(file) {
                self.check_file(tenant, principal, file).await?;
                self.attach_file(tenant, principal, id, file).await?;
                fresh = Some(file);
            }
        }
        let attempt = || self.update_once(tenant, principal, id, &edits, expected);
        let updated = tenant.db().write_with_retry(attempt).await;
        if let Ok((_, Some(old))) = &updated {
            self.release(tenant, modules_common::caller::actor(principal), id, &[*old]).await;
        }
        if let Some(file) = fresh {
            // Cả khi lệnh hỏng: file mới khi đó không phải của giấy tờ nên được thả ra.
            self.keep_attached(tenant, principal, id, file).await;
        }
        updated.map(|(full, _)| full)
    }

    /// Kèm file mà giấy tờ vừa thôi giữ.
    async fn update_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        edits: &DocumentEdits,
        expected: Option<Timestamp>,
    ) -> Result<(DocumentFull, Option<Uuid>), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock(&transaction, principal, id, expected).await?;
        if before.row.confirmed_at.is_some() {
            require_person(principal)?;
        }
        ensure_in_use(&before.row)?;
        let mut after = before.clone();
        let row = &mut after.row;
        let mut problems = Vec::new();
        if let Some(number) = &edits.number {
            row.number = text::line("number", number, 1, NUMBER_MAX, &mut problems);
        }
        if let Some(issuer) = &edits.issuer {
            row.issuer = text::line("issuer", issuer, 1, ISSUER_MAX, &mut problems);
        }
        if let Some(holder) = &edits.holder {
            row.holder = check_holder(&row.kind, holder, &mut problems)?;
        }
        if let Some(note) = &edits.note {
            row.note = text::paragraphs("note", note, NOTE_MAX, &mut problems);
        }
        row.issued_on = edits.issued_on.unwrap_or(row.issued_on);
        row.expires_on = edits.expires_on.unwrap_or(row.expires_on);
        row.file_id = edits.file_id.unwrap_or(row.file_id);
        check_dates(&row.kind, row.issued_on, row.expires_on, &mut problems)?;
        if row.whole_unit && !edits.add_product_ids.is_empty() {
            problems.push(FieldError::new(
                "add_product_ids",
                "not_allowed",
                "must be empty when `whole_unit` is `true`",
            ));
        }
        fail_if(problems)?;
        unlink(&transaction, &mut after, &edits.remove_product_ids).await?;
        link(&transaction, tenant, &mut after, &edits.add_product_ids).await?;
        if after == before {
            transaction.rollback().await?;
            return Ok((before, None));
        }
        let row = after.row.clone();
        let update = transaction
            .update::<Document>()
            .set(Document::NUMBER, row.number)
            .set(Document::ISSUER, row.issuer)
            .set(Document::HOLDER, row.holder)
            .set(Document::NOTE, row.note)
            .set(Document::ISSUED_ON, row.issued_on)
            .set(Document::EXPIRES_ON, row.expires_on)
            .set(Document::FILE_ID, row.file_id)
            .set(Document::UPDATED_AT, Timestamp::now())
            .filter(Document::ID.eq(id));
        let updated = update.returning().await?;
        let old = before.row.file_id.filter(|old| after.row.file_id != Some(*old));
        if let Some(old) = old {
            queue_release(&transaction, tenant, id, vec![old]).await?;
        }
        let full = self.finish(transaction, tenant, principal, before, updated, after.product_ids);
        Ok((full.await?, old))
    }

    /// Một người xác nhận đã đối chiếu giấy tờ với bản gốc, đúng phiên bản họ xem.
    pub(crate) async fn confirm(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<DocumentFull, Error> {
        require_person(principal)?;
        let set =
            |row: &mut Document| row.confirmed_at = row.confirmed_at.or(Some(Timestamp::now()));
        self.mark(tenant, principal, id, expected, &set).await
    }

    /// Thôi dùng từ hôm nay: hàng chỉ dựa vào nó bị ngừng bán ở lượt kiểm sau vài phút.
    pub(crate) async fn withdraw(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<DocumentFull, Error> {
        require_person(principal)?;
        let set = |row: &mut Document| row.withdrawn_on = Some(today());
        self.mark(tenant, principal, id, expected, &set).await
    }

    async fn mark(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
        set: &(dyn Fn(&mut Document) + Sync),
    ) -> Result<DocumentFull, Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock(&transaction, principal, id, expected).await?;
            ensure_in_use(&before.row)?;
            let mut after = before.clone();
            set(&mut after.row);
            if after == before {
                transaction.rollback().await?;
                return Ok(before);
            }
            let update = transaction
                .update::<Document>()
                .set(Document::CONFIRMED_AT, after.row.confirmed_at)
                .set(Document::WITHDRAWN_ON, after.row.withdrawn_on)
                .set(Document::UPDATED_AT, Timestamp::now())
                .filter(Document::ID.eq(id));
            let updated = update.returning().await?;
            self.finish(transaction, tenant, principal, before, updated, after.product_ids).await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Xoá giấy tờ chưa ai xác nhận. Đã xác nhận thì phải giữ: thôi dùng nó.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock(&transaction, principal, id, expected).await?;
        if before.row.confirmed_at.is_some() {
            return Err(Error::conflict(
                "catalog.document_confirmed",
                "A confirmed document stays on record: products were sold on the strength of it. Withdraw it instead.",
            ));
        }
        let links = DocumentProduct::DOCUMENT_ID.eq(id);
        transaction.delete::<DocumentProduct>().filter(links).exec().await?;
        transaction.delete::<Document>().filter(Document::ID.eq(id)).exec().await?;
        let event = DocumentDeleted(Change::deleted(before.snapshot()));
        self.record(&transaction, tenant, principal, id, &event).await?;
        let files: Vec<Uuid> = before.row.file_id.into_iter().collect();
        if !files.is_empty() {
            queue_release(&transaction, tenant, id, files.clone()).await?;
        }
        transaction.commit().await?;
        self.release(tenant, modules_common::caller::actor(principal), id, &files).await;
        Ok(())
    }

    /// Sau khi ghi dòng (`updated`): event, xếp lượt kiểm, rồi commit.
    async fn finish(
        &self,
        transaction: TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: DocumentFull,
        updated: Vec<Document>,
        product_ids: Vec<Uuid>,
    ) -> Result<DocumentFull, Error> {
        let row = updated.into_iter().next().ok_or_else(version::changed)?;
        let after = DocumentFull { row, product_ids };
        let event = DocumentUpdated(Change::updated(before.snapshot(), after.snapshot()));
        self.record(&transaction, tenant, principal, after.row.id, &event).await?;
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        transaction.commit().await?;
        Ok(after)
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let (subject, actor) =
            (Some(format!("catalog.document:{id}")), modules_common::caller::actor(principal));
        self.outbox.record(transaction, tenant, actor, subject, event).await
    }
}

/// Khoá giấy tờ `id`, kiểm quyền ghi ở nút của nó, rồi phiên bản.
async fn lock(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<DocumentFull, Error> {
    let find = transaction.find::<Document>().filter(Document::ID.eq(id)).for_update();
    let row = find.one().await?.ok_or_else(|| not_found(id))?;
    may_write(transaction, principal, &CATALOG_DOCUMENTS_WRITE, &row, true).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    let product_ids = links_of(transaction, [id]).await?.remove(&id).unwrap_or_default();
    Ok(DocumentFull { row, product_ids })
}

/// Quyền ghi ở nút của giấy tờ; không đọc được nó thì 404. `writing`: trong transaction ghi.
async fn may_write<D: Executor>(
    db: &D,
    principal: &Principal,
    permission: &ScopedPermission,
    row: &Document,
    writing: bool,
) -> Result<(), Error> {
    let target = || scope::target(row.org_id);
    let checked = if writing {
        principal.require_write_at(db, permission, target()).await
    } else {
        principal.require_at(db, permission, target()).await
    };
    let Err(error) = checked else { return Ok(()) };
    let unit = Unit::read_with(&CATALOG_DOCUMENTS_READ);
    Err(unit.conceal(principal, db, row.org_id, error, || not_found(row.id)).await?)
}

fn ensure_in_use(row: &Document) -> Result<(), Error> {
    if row.withdrawn_on.is_none() {
        return Ok(());
    }
    Err(Error::conflict(
        "catalog.document_withdrawn",
        "The document was withdrawn and can no longer be changed; add a new one.",
    ))
}

/// ID sản phẩm của các giấy tờ `ids`, sắp theo ID.
async fn links_of<D: Queries + Sync>(
    db: &D,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<Uuid>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<DocumentProduct>().filter(DocumentProduct::DOCUMENT_ID.is_in(ids));
    let mut links: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for row in find.order_asc(DocumentProduct::PRODUCT_ID).all().await? {
        links.entry(row.document_id).or_default().push(row.product_id);
    }
    Ok(links)
}

/// Gắn các sản phẩm `ids`: phải ở nút của giấy tờ hay nút dưới nó.
async fn link(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &mut DocumentFull,
    ids: &[Uuid],
) -> Result<(), Error> {
    let known: BTreeSet<Uuid> = full.product_ids.iter().copied().collect();
    let fresh: BTreeSet<Uuid> = ids.iter().copied().filter(|id| !known.contains(id)).collect();
    if fresh.is_empty() {
        return Ok(());
    }
    if known.len() + fresh.len() > PRODUCTS_MAX {
        return Err(Error::validation(vec![
            FieldError::new("product_ids", "length", "must have at most {max} entries")
                .with_param("max", PRODUCTS_MAX),
        ]));
    }
    let find = transaction.find::<Product>().filter(Product::ID.is_in(fresh.iter().copied()));
    let rows = find.select((Product::ID, Product::ORG_ID)).all().await?;
    let mut usable = rows.len() == fresh.len();
    let units: BTreeSet<Uuid> = rows.iter().map(|(_, org)| *org).collect();
    for unit in units.into_iter().filter(|unit| *unit != full.row.org_id) {
        usable &= scope::chain(transaction, tenant, unit).await?.contains(&full.row.org_id);
    }
    if !usable {
        return Err(Error::validation(vec![FieldError::new(
            "product_ids",
            "not_found",
            "lists a product that does not exist or belongs to another unit",
        )]));
    }
    let links = fresh.iter().map(|product_id| DocumentProduct {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        document_id: full.row.id,
        product_id: *product_id,
    });
    transaction.insert_many(links.collect::<Vec<_>>()).exec().await?;
    full.product_ids.extend(fresh);
    full.product_ids.sort_unstable();
    Ok(())
}

/// Bỏ các sản phẩm `ids` khỏi giấy tờ. Hàng đang bán dựa vào tờ đã xác nhận thì không bỏ được: bỏ là mất dấu vì sao hàng từng được bán.
async fn unlink(
    transaction: &TenantTx,
    full: &mut DocumentFull,
    ids: &[Uuid],
) -> Result<(), Error> {
    let gone: BTreeSet<Uuid> =
        ids.iter().copied().filter(|id| full.product_ids.contains(id)).collect();
    if gone.is_empty() {
        return Ok(());
    }
    if full.row.confirmed_at.is_some() {
        // Khoá chia sẻ: lệnh mở bán đang chạy phải xong trước, rồi mới biết hàng có đang bán không.
        let find = transaction.find::<Product>().filter(Product::ID.is_in(gone.iter().copied()));
        let rows = find.order_asc(Product::ID).for_share().all().await?;
        if rows.iter().any(|row| row.status == Status::Active.as_str()) {
            return Err(Error::conflict(
                "catalog.document_in_use",
                "A product on sale relies on this document; stop selling it first, or withdraw the document.",
            ));
        }
    }
    let of_document = Cond::all()
        .with(DocumentProduct::DOCUMENT_ID.eq(full.row.id))
        .with(DocumentProduct::PRODUCT_ID.is_in(gone.iter().copied()));
    transaction.delete::<DocumentProduct>().filter(of_document).exec().await?;
    full.product_ids.retain(|id| !gone.contains(id));
    Ok(())
}

/// Cấp cho ai: bắt buộc với loại giấy mà luật đòi nêu.
fn check_holder(kind: &str, given: &str, problems: &mut Vec<FieldError>) -> Result<String, Error> {
    let needed = pack::law()?.document_kind(kind).is_some_and(|known| known.needs_holder);
    Ok(text::line("holder", given, usize::from(needed), ISSUER_MAX, problems))
}

fn check_dates(
    kind: &str,
    issued: Option<Date>,
    expires: Option<Date>,
    problems: &mut Vec<FieldError>,
) -> Result<(), Error> {
    let needed = pack::law()?.document_kind(kind).is_some_and(|known| known.needs_issue_date);
    if needed && issued.is_none() {
        problems.push(FieldError::new(
            "issued_on",
            "required",
            "the law has shops publish the issue date of a document of this kind",
        ));
    }
    check_day("issued_on", issued, problems);
    check_day("expires_on", expires, problems);
    if issued.is_some_and(|day| day > today()) {
        problems.push(FieldError::new("issued_on", "range", "must not be later than today"));
    }
    if issued.zip(expires).is_some_and(|(issued, expires)| expires < issued) {
        problems.push(FieldError::new("expires_on", "range", "must be later than the start"));
    }
    Ok(())
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.document_not_found", "There is no document `{id}`.")
        .with_param("id", id)
}

pub(super) fn file_missing(id: Uuid) -> Error {
    Error::not_found("catalog.document_has_no_file", "The document `{id}` has no file.")
        .with_param("id", id)
}
