//! SEO của sản phẩm và danh mục, chữ mô tả ảnh, ảnh danh mục, logo thương hiệu. Luật nằm ở đây; `seo/http.rs` và tool MCP chỉ gọi vào.
//!
//! Danh mục và thương hiệu hiện ngay trên website nên ảnh chưa công khai vẫn đặt được, endpoint công khai chỉ chưa có địa chỉ ảnh. Mỗi
//! lệnh sửa đúng một bản ghi, theo phiên bản của nó, và đổi phiên bản đó.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_files::api::RecordKey;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Change, Delivered, Event as _, EventHandler};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use content::api::Content;
use uuid::Uuid;

use super::edit::{Alts, check_alts, no_such_language};
use super::former::Redirect;
use super::meta::{self, Seo};
use super::prefixes;
use crate::addresses::{Address, Page};
use crate::ai_label::{self, AiLabel};
use crate::brands::{self, BrandService};
use crate::categories::{self, CategoryFull, CategoryService};
use crate::closing::{BRAND_KIND, CATEGORY_KIND};
use crate::config::Shops;
use crate::entity::{Brand, Category, CategoryText, ProductText};
use crate::events::{BrandDeleted, BrandUpdated, CategoryDeleted, CategoryUpdated};
use crate::images::{ProductImages, doer};
use crate::permissions::CATALOG_MANAGE;
use crate::products::{ProductFull, ProductService};
use crate::products_edit::Edit;
use crate::scope;

pub(crate) struct SeoService {
    pub(crate) products: Arc<ProductService>,
    pub(crate) categories: Arc<CategoryService>,
    pub(crate) brands: Arc<BrandService>,
    pub(crate) shops: Shops,
    pub(crate) content: Arc<dyn Content>,
    pub(crate) images: ProductImages,
}

impl SeoService {
    pub(crate) async fn set_product_seo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
        input: Seo,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Error> {
        let mut seo = meta::check(input)?;
        if !seo.canonical_url.is_empty() {
            let read = tenant.db().read_latest();
            let find = read.find::<ProductText>().filter(ProductText::PRODUCT_ID.eq(id));
            let find = find.filter(ProductText::LOCALE.eq(locale.to_owned()));
            let slugs = find.select((ProductText::SLUG,)).all().await?;
            let slugs = slugs.into_iter().map(|(slug,)| slug).collect();
            seo.canonical_url =
                self.canonical(tenant, Page::Product, id, locale, slugs, seo.canonical_url).await?;
        }
        // `edit` kiểm quyền, phiên bản và ngôn ngữ trong transaction.
        self.products.edit(tenant, principal, id, Edit::Seo(locale.to_owned(), seo), expected).await
    }

    pub(crate) async fn set_product_alts(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        file: Uuid,
        alts: Alts,
        expected: Option<Timestamp>,
    ) -> Result<ProductFull, Error> {
        self.products.edit(tenant, principal, id, Edit::Alts(file, alts), expected).await
    }

    pub(crate) async fn set_category_seo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        locale: &str,
        input: Seo,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        let mut seo = meta::check(input)?;
        if !seo.canonical_url.is_empty() {
            let read = tenant.db().read_latest();
            let find = read.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.eq(id));
            let find = find.filter(CategoryText::LOCALE.eq(locale.to_owned()));
            let slugs = find.select((CategoryText::SLUG,)).all().await?;
            let slugs = slugs.into_iter().map(|(slug,)| slug).collect();
            seo.canonical_url = self
                .canonical(tenant, Page::Category, id, locale, slugs, seo.canonical_url)
                .await?;
        }
        let transaction = tenant.db().begin_write().await?;
        let after = write_category_seo(
            &self.categories,
            &transaction,
            tenant,
            principal,
            id,
            locale,
            seo,
            expected,
        )
        .await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Đặt ảnh của danh mục (`None`: bỏ ảnh) và thay chữ mô tả ảnh ở mọi ngôn ngữ danh mục có.
    pub(crate) async fn set_category_image(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        (file, alts): (Option<Uuid>, Alts),
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        let shop = self.shops.of(tenant).await?;
        // Kiểm quyền trước khi chạm `files`; kiểm lại trong transaction.
        let read = tenant.db().read_latest();
        let found = categories::load(&read, id).await?;
        let org = found.category.org_id;
        let hidden = || categories::not_found(id);
        scope::early(principal, &read, &CATALOG_MANAGE, org, hidden).await?;
        let known: Vec<String> = found.texts.iter().map(|text| text.locale.clone()).collect();
        let alts = check_alts(&shop, alts, &known)?;
        let record = RecordKey::new(CATEGORY_KIND, id)?;
        let fresh = fresh(file, found.category.image_file_id);
        self.images.check(tenant, principal, "file_id", &fresh).await?;
        self.images.attach(tenant, principal, &record, "file_id", &fresh).await?;
        let write = async {
            let transaction = tenant.db().begin_write().await?;
            let before =
                self.categories.lock_for_write(&transaction, principal, id, expected).await?;
            let mut after = before.clone();
            if alts.keys().any(|locale| !after.texts.iter().any(|text| text.locale == *locale)) {
                return Err(no_such_language());
            }
            for text in &mut after.texts {
                let alt = alts.get(&text.locale).cloned().unwrap_or_default();
                if alt != text.image_alt {
                    text.image_alt = alt.clone();
                    text.ai_label = label(&transaction, principal, &before, text, true).await?;
                    transaction
                        .update::<CategoryText>()
                        .set(CategoryText::IMAGE_ALT, alt)
                        .set(CategoryText::AI_LABEL, text.ai_label.clone())
                        .filter(CategoryText::ID.eq(text.id))
                        .exec()
                        .await?;
                }
            }
            let update = transaction
                .update::<Category>()
                .set(Category::IMAGE_FILE_ID, file)
                .set(Category::UPDATED_AT, Timestamp::now())
                .filter(Category::ID.eq(id));
            after.category =
                update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
            let after =
                self.categories.updated(&transaction, tenant, principal, before, after).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let written = write.await;
        self.settle(
            tenant,
            principal,
            &record,
            &fresh,
            written.is_ok(),
            category_image(tenant, id),
        )
        .await;
        if written.is_ok() && !fresh.is_empty() {
            // Danh mục đang ẩn thì ảnh vừa đặt cũng chưa được mở bằng địa chỉ của nó.
            self.images
                .settle_category_now(tenant, modules_common::caller::actor(principal), id)
                .await;
        }
        written
    }

    /// Đặt logo của thương hiệu (`None`: bỏ logo).
    pub(crate) async fn set_brand_logo(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        file: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<Brand, Error> {
        let read = tenant.db().read_latest();
        let found = read.find::<Brand>().filter(Brand::ID.eq(id)).one().await?;
        let found = found.ok_or_else(|| brands::not_found(id))?;
        let hidden = || brands::not_found(id);
        scope::early(principal, &read, &CATALOG_MANAGE, found.org_id, hidden).await?;
        let record = RecordKey::new(BRAND_KIND, id)?;
        let fresh = fresh(file, found.logo_file_id);
        self.images.check(tenant, principal, "file_id", &fresh).await?;
        self.images.attach(tenant, principal, &record, "file_id", &fresh).await?;
        let write = async {
            let transaction = tenant.db().begin_write().await?;
            let before = brands::lock_for_write(&transaction, principal, id, expected).await?;
            let update = transaction
                .update::<Brand>()
                .set(Brand::LOGO_FILE_ID, file)
                .set(Brand::UPDATED_AT, Timestamp::now())
                .filter(Brand::ID.eq(id));
            let after =
                update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
            let change = Change::updated(brands::snapshot(&before), brands::snapshot(&after));
            let event = BrandUpdated(change);
            self.brands.record(&transaction, tenant, principal, id, &event).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let written = write.await;
        self.settle(tenant, principal, &record, &fresh, written.is_ok(), brand_logo(tenant, id))
            .await;
        written
    }

    /// Dạng lưu của canonical: trỏ chính trang (slug hiện tại `slugs`, hay slug cũ của nó) ở một website thì đi theo slug.
    async fn canonical(
        &self,
        tenant: &TenantContext,
        page: Page,
        id: Uuid,
        locale: &str,
        mut slugs: Vec<String>,
        canonical: String,
    ) -> Result<String, Error> {
        let read = tenant.db().read_latest();
        let former = read
            .find::<Redirect>()
            .filter(Redirect::TARGET_ID.eq(id))
            .filter(Redirect::LOCALE.eq(locale.to_owned()));
        let former = former.select((Redirect::SLUG,)).all().await?;
        slugs.extend(former.into_iter().map(|(slug,)| slug));
        let websites = prefixes::websites(&self.shops, self.content.as_ref(), tenant).await?;
        let websites: Vec<_> = websites
            .into_iter()
            .map(|(site, settled)| {
                let default_locale = site.addresses.default_locale.clone();
                (site, Address { prefixes: settled.prefixes, default_locale })
            })
            .collect();
        Ok(meta::stored(&canonical, &websites, page, locale, &slugs))
    }

    /// Phần sau transaction: gắn lại file mới (lần đối chiếu khác có thể vừa gỡ nó), gỡ file không còn dùng. Lỗi ở đây chỉ ghi log:
    /// lệnh đã xong, và event của nó đối chiếu lần nữa.
    async fn settle(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        record: &RecordKey,
        fresh: &[Uuid],
        written: bool,
        used: impl Future<Output = Result<Option<HashSet<Uuid>>, Error>> + Send,
    ) {
        let settled = async {
            if written {
                self.images.attach(tenant, principal, record, "file_id", fresh).await?;
            }
            self.images.reconcile(tenant, principal, record, used).await
        };
        if let Err(error) = settled.await {
            tracing::warn!(%error, "catalog: settling the picture of a category or brand failed");
        }
    }
}

/// Nhãn AI của chữ `text` của danh mục sau khi SEO hay chữ mô tả ảnh của nó được ghi (`writes`).
async fn label(
    transaction: &TenantTx,
    principal: &Principal,
    category: &CategoryFull,
    text: &CategoryText,
    writes: bool,
) -> Result<String, Error> {
    let at = (category.category.id, category.category.org_id);
    let before = AiLabel::stored(&text.ai_label);
    let label = ai_label::settled(transaction, principal, at, before, None, writes).await?;
    Ok(label.as_str().to_owned())
}

/// Ghi SEO (đã kiểm, ở dạng lưu) của danh mục trong transaction của bên gọi: khoá, quyền, phiên bản, event. Không commit.
#[allow(clippy::too_many_arguments)] // Như `set_category_seo`, thêm transaction.
pub(crate) async fn write_category_seo(
    categories: &CategoryService,
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    id: Uuid,
    locale: &str,
    seo: Seo,
    expected: Option<Timestamp>,
) -> Result<CategoryFull, Error> {
    let before = categories.lock_for_write(transaction, principal, id, expected).await?;
    let mut after = before.clone();
    let text = after.texts.iter_mut().find(|text| text.locale == locale);
    let text = text.ok_or_else(no_such_language)?;
    text.meta_title = seo.meta_title;
    text.meta_description = seo.meta_description;
    text.canonical_url = seo.canonical_url;
    text.noindex = seo.noindex;
    let old = before.texts.iter().find(|one| one.locale == locale);
    text.ai_label = label(transaction, principal, &before, text, old != Some(&*text)).await?;
    transaction
        .update::<CategoryText>()
        .set(CategoryText::META_TITLE, text.meta_title.clone())
        .set(CategoryText::META_DESCRIPTION, text.meta_description.clone())
        .set(CategoryText::CANONICAL_URL, text.canonical_url.clone())
        .set(CategoryText::NOINDEX, text.noindex)
        .set(CategoryText::AI_LABEL, text.ai_label.clone())
        .filter(CategoryText::ID.eq(text.id))
        .exec()
        .await?;
    let update = transaction
        .update::<Category>()
        .set(Category::UPDATED_AT, Timestamp::now())
        .filter(Category::ID.eq(id));
    after.category = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
    categories.updated(transaction, tenant, principal, before, after).await
}

fn fresh(file: Option<Uuid>, current: Option<Uuid>) -> Vec<Uuid> {
    file.into_iter().filter(|file| Some(*file) != current).collect()
}

/// `None`: danh mục không còn.
async fn category_image(tenant: &TenantContext, id: Uuid) -> Result<Option<HashSet<Uuid>>, Error> {
    let read = tenant.db().read_latest();
    let row = read.find::<Category>().filter(Category::ID.eq(id)).one().await?;
    Ok(row.map(|row| row.image_file_id.into_iter().collect()))
}

async fn brand_logo(tenant: &TenantContext, id: Uuid) -> Result<Option<HashSet<Uuid>>, Error> {
    let read = tenant.db().read_latest();
    let row = read.find::<Brand>().filter(Brand::ID.eq(id)).one().await?;
    Ok(row.map(|row| row.logo_file_id.into_iter().collect()))
}

/// Event của chính module về danh mục, thương hiệu: gỡ file không còn dùng (xoá thì gỡ hết).
pub(crate) const WATCHED: [&str; 4] =
    [CategoryUpdated::NAME, CategoryDeleted::NAME, BrandUpdated::NAME, BrandDeleted::NAME];

#[autoxide_kernel::async_trait]
impl EventHandler for SeoService {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some((kind, id)) = event.subject.as_deref().and_then(|one| one.split_once(':')) else {
            return Ok(());
        };
        let Ok(id) = Uuid::try_parse(id) else { return Ok(()) };
        let (tenant, principal) = (&event.tenant, doer(&event.actor));
        let record = RecordKey::new(kind, id)?;
        match kind {
            CATEGORY_KIND => {
                let used = category_image(tenant, id);
                self.images.reconcile(tenant, &principal, &record, used).await
            }
            BRAND_KIND => {
                let used = brand_logo(tenant, id);
                self.images.reconcile(tenant, &principal, &record, used).await
            }
            _ => Ok(()),
        }
    }
}
