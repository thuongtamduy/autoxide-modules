//! Thương hiệu. Luật nằm ở đây; `categories_http.rs` và tool MCP chỉ gọi vào.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::categories::{NAME_MAX, fail_if};
use crate::entity::{Brand, Product};
use crate::events::{BrandCreated, BrandDeleted, BrandSnapshot, BrandUpdated};
use crate::images::ProductImages;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::search::finder;
use crate::search::refresh::{Refresher, Which};
use crate::seo::former;
use crate::{closing, scope, text, versions};

const NO_OWNER: Option<Col<Brand, Uuid>> = None;

#[derive(Debug, Clone)]
pub(crate) struct NewBrand {
    pub org_id: Option<Uuid>,
    pub name: String,
    pub slug: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct BrandChanges {
    pub name: Option<String>,
    pub slug: Option<String>,
}

pub(crate) struct BrandService {
    outbox: Outbox,
    refresher: Refresher,
    images: ProductImages,
}

impl BrandService {
    pub(crate) fn new(outbox: Outbox, refresher: Refresher, images: ProductImages) -> Self {
        BrandService { outbox, refresher, images }
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewBrand,
    ) -> Result<Brand, Error> {
        let transaction = tenant.db().begin_write().await?;
        let brand = self.create_within(&transaction, tenant, principal, input).await?;
        transaction.commit().await?;
        Ok(brand)
    }

    /// Tạo trong transaction của bên gọi (nhập file). Không commit.
    pub(crate) async fn create_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewBrand,
    ) -> Result<Brand, Error> {
        let mut problems = Vec::new();
        let name = text::line("name", &input.name, 1, NAME_MAX, &mut problems);
        let slug = text::slug("slug", input.slug.as_deref(), &name, &mut problems);
        fail_if(problems)?;
        let org = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(transaction, &CATALOG_MANAGE).await?.as_uuid(),
        };
        let now = Timestamp::now();
        let brand = Brand {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name_folded: text::fold(&name),
            search_key: finder::key_of([name.as_str()]),
            name,
            slug,
            logo_file_id: None,
            created_at: now,
            updated_at: now,
        };
        principal.require_write_at(transaction, &CATALOG_MANAGE, scope::target(org)).await?;
        let inserted = transaction.insert(brand.clone()).exec().await;
        inserted.map_err(|error| slug_conflict(error, &brand.slug))?;
        former::brand(transaction, None, Some(&brand)).await?;
        let event = BrandCreated(Change::created(snapshot(&brand)));
        self.record(transaction, tenant, principal, brand.id, &event).await?;
        Ok(brand)
    }

    /// Một trang thương hiệu, A → Z theo tên đã bỏ dấu; `q` (đã chuẩn hoá) tìm trong tên.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        q: Option<&str>,
        page: &PageRequest,
    ) -> Result<Page<Brand>, Error> {
        let scope = principal.scope(&CATALOG_READ, Brand::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Brand>().filter(scope);
        if let Some(q) = q {
            find = find.filter(Brand::NAME_FOLDED.contains_verbatim(q));
        }
        find.page_by(Brand::NAME_FOLDED, |row| row.name_folded.clone(), Brand::ID, page).await
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Brand, Error> {
        let read = tenant.db().read();
        let found = read.find::<Brand>().filter(Brand::ID.eq(id)).one().await?;
        let brand = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, brand.org_id, || not_found(id)).await?;
        Ok(brand)
    }

    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: BrandChanges,
        expected: Option<Timestamp>,
    ) -> Result<Brand, Error> {
        // Kẹt khoá với lệnh khác thì database huỷ một bên: chạy lại bên đó, từ đầu.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let changes = changes.clone();
            let after =
                self.update_within(&transaction, tenant, principal, id, changes, expected).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Sửa trong transaction của bên gọi (nhập file). Không commit.
    pub(crate) async fn update_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: BrandChanges,
        expected: Option<Timestamp>,
    ) -> Result<Brand, Error> {
        let before = lock_for_write(transaction, principal, id, expected).await?;
        let mut problems = Vec::new();
        let name = match &changes.name {
            Some(name) => text::line("name", name, 1, NAME_MAX, &mut problems),
            None => before.name.clone(),
        };
        // Đổi tên không đổi slug: địa chỉ đang dùng giữ nguyên.
        let slug = changes.slug.as_deref().unwrap_or(&before.slug);
        let slug = text::slug("slug", Some(slug), &name, &mut problems);
        fail_if(problems)?;
        let update = transaction
            .update::<Brand>()
            .set(Brand::NAME_FOLDED, text::fold(&name))
            .set(Brand::SEARCH_KEY, finder::key_of([name.as_str()]))
            .set(Brand::NAME, name)
            .set(Brand::SLUG, slug.clone())
            .set(Brand::UPDATED_AT, Timestamp::now())
            .filter(Brand::ID.eq(id));
        let changed = update.returning().await.map_err(|error| slug_conflict(error, &slug))?;
        let after = changed.into_iter().next().ok_or_else(version::changed)?;
        former::brand(transaction, Some(&before), Some(&after)).await?;
        if before.name != after.name {
            // Khoá tìm của mọi sản phẩm mang nó chép tên này.
            self.refresher.enqueue(transaction, tenant, Which::Brand(id)).await?;
            versions::job::enqueue(transaction, tenant, versions::job::Which::Brand(id)).await?;
        }
        let event = BrandUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.record(transaction, tenant, principal, id, &event).await?;
        Ok(after)
    }

    /// Xoá thương hiệu không còn sản phẩm nào dùng. Sản phẩm trong thùng rác thì chỉ mất thương hiệu.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        // Giữ nhiều dòng của thùng rác một lúc: kẹt khoá với job dọn thì chạy lại.
        let attempt = || self.delete_once(tenant, principal, id, expected);
        tenant.db().write_with_retry(attempt).await?;
        let actor = Actor::from(principal);
        self.images.withdraw_now(tenant, actor, closing::BRAND_KIND, id).await;
        Ok(())
    }

    async fn delete_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng thương hiệu bị khoá: lệnh đặt thương hiệu cho sản phẩm (khoá chia sẻ trên nó) phải chờ.
        let before = lock_for_write(&transaction, principal, id, expected).await?;
        transaction
            .update::<Product>()
            .only_deleted()
            .set(Product::BRAND_ID, None)
            .filter(Product::BRAND_ID.eq(Some(id)))
            .exec()
            .await?;
        // Đếm SAU câu trên: nó chờ lệnh khôi phục đang giữ dòng sản phẩm, và bỏ qua dòng vừa sống lại. Đếm trước thì không thấy sản phẩm đó.
        let used = transaction.find::<Product>().filter(Product::BRAND_ID.eq(Some(id))).count();
        let used = used.await?;
        if used > 0 {
            return Err(Error::conflict(
                "catalog.brand_in_use",
                "{count} products still have this brand; change them first.",
            )
            .with_param("count", used));
        }
        transaction.delete::<Brand>().filter(Brand::ID.eq(id)).exec().await?;
        former::brand(&transaction, Some(&before), None).await?;
        let event = BrandDeleted(Change::deleted(snapshot(&before)));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await
    }

    pub(crate) async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = Some(format!("catalog.brand:{id}"));
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, event).await
    }
}

/// Khoá dòng thương hiệu, kiểm quyền quản lý ở nút của nó, rồi phiên bản.
pub(crate) async fn lock_for_write(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Brand, Error> {
    let found = transaction.find::<Brand>().filter(Brand::ID.eq(id)).for_update().one().await?;
    let brand = found.ok_or_else(|| not_found(id))?;
    scope::write(principal, transaction, &CATALOG_MANAGE, brand.org_id, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != brand.updated_at) {
        return Err(version::changed());
    }
    Ok(brand)
}

pub(crate) fn snapshot(brand: &Brand) -> BrandSnapshot {
    BrandSnapshot { org_id: brand.org_id, name: brand.name.clone(), slug: brand.slug.clone() }
}

fn slug_conflict(error: Error, slug: &str) -> Error {
    if !is_unique_violation(&error) {
        return error;
    }
    Error::conflict("catalog.brand_slug_taken", "Another brand already uses the slug `{slug}`.")
        .with_param("slug", slug)
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.brand_not_found", "There is no brand `{id}`.").with_param("id", id)
}
