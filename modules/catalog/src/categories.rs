//! Danh mục sản phẩm. Luật nằm ở đây; `categories_http.rs` và tool MCP chỉ gọi vào.
//!
//! - Hiện ngay trên website, không có bản nháp: muốn chuẩn bị trước thì tạo với `visible = false`.
//! - Xoá danh mục: gỡ khỏi mọi sản phẩm (kể cả của nút dưới, kể cả trong thùng rác), không đổi phiên bản của chúng; còn danh mục
//!   con thì không xoá được.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    AcceptedBy, Col, Queries, Tenant, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change, Event, Outbox};
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use crate::ai_label::{self, AiLabel};
use crate::config::{Shop, Shops, canonical, is_locale};
use crate::entity::{Category, CategoryText, ProductCategory};
use crate::events::{
    CategoryCreated, CategoryDeleted, CategorySnapshot, CategoryUpdated, NameSnapshot,
};
use crate::images::ProductImages;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::readiness::job::recheck_soon;
use crate::restrictions::{self, entity::TargetKind};
use crate::rules::leaving::{Labelled, ensure_may_drop, ensure_may_leave};
use crate::search::finder;
use crate::seo::former;
use crate::{closing, scope, text, tree, twin_id, versions};

pub(crate) const NAME_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 2000;
/// Số ngôn ngữ tối đa của một danh mục hay sản phẩm.
pub(crate) const TEXTS_MAX: usize = 20;
const SORT_ORDER_MAX: i32 = 1_000_000;

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<Category, Uuid>> = None;

/// Danh mục kèm chữ theo ngôn ngữ (sắp theo ngôn ngữ).
#[derive(Debug, Clone)]
pub(crate) struct CategoryFull {
    pub category: Category,
    pub texts: Vec<CategoryText>,
}

/// Chữ ở một ngôn ngữ, chưa kiểm. `None`: khi sửa là giữ nguyên.
#[derive(Debug, Clone)]
pub(crate) struct TextInput {
    pub locale: String,
    pub name: String,
    pub slug: Option<String>,
    pub description: Option<String>,
    /// Nhãn AI đặt tay (`ai_label.rs`).
    pub ai_label: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewCategory {
    pub org_id: Option<Uuid>,
    pub parent_id: Option<Uuid>,
    pub sort_order: i32,
    pub visible: bool,
    pub texts: Vec<TextInput>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CategoryChanges {
    pub sort_order: Option<i32>,
    pub visible: Option<bool>,
    pub upsert: Vec<TextInput>,
    pub remove_locales: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CategoryFilter {
    /// Chỉ con trực tiếp của danh mục này.
    pub parent_id: Option<Uuid>,
    /// Chỉ danh mục gốc.
    pub root: bool,
}

/// Chữ đã kiểm.
#[derive(Clone)]
struct CheckedText {
    locale: String,
    name: String,
    slug: String,
    description: String,
    /// Dòng đang có của ngôn ngữ này: SEO và chữ mô tả ảnh giữ nguyên khi sửa chữ.
    kept: Option<CategoryText>,
    asked: Option<AiLabel>,
}

pub(crate) struct CategoryService {
    outbox: Outbox,
    jobs: JobQueue,
    shops: Shops,
    images: ProductImages,
}

impl CategoryService {
    pub(crate) fn new(outbox: Outbox, jobs: JobQueue, shops: Shops, images: ProductImages) -> Self {
        CategoryService { outbox, jobs, shops, images }
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewCategory,
    ) -> Result<CategoryFull, Error> {
        let shop = self.shops.of(tenant).await?;
        // Kẹt khoá với lệnh khác thì database huỷ một bên: chạy lại bên đó.
        let attempt = || async {
            let transaction = tenant.db().begin_write().await?;
            let made =
                self.create_within(&transaction, tenant, principal, &shop, input.clone()).await?;
            transaction.commit().await?;
            Ok(made)
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Tạo trong transaction của bên gọi (nhập file): kiểm, quyền ở nút, cây, event. Không commit.
    pub(crate) async fn create_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        input: NewCategory,
    ) -> Result<CategoryFull, Error> {
        let mut problems = Vec::new();
        check_sort_order(Some(input.sort_order), &mut problems);
        let texts = check_texts(&input.texts, &[], &mut problems);
        fail_if(problems)?;
        ensure_enabled(shop, &texts, &[])?;
        let org = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(transaction, &CATALOG_MANAGE).await?.as_uuid(),
        };
        let now = Timestamp::now();
        let category = Category {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            parent_id: input.parent_id,
            sort_order: input.sort_order,
            visible: input.visible,
            image_file_id: None,
            search_key: finder::key_of(texts.iter().map(|text| text.name.as_str())),
            created_at: now,
            updated_at: now,
        };
        principal.require_write_at(transaction, &CATALOG_MANAGE, scope::target(org)).await?;
        if let Some(parent) = category.parent_id {
            tree::lock(transaction).await?;
            let above = parent_path(transaction, tenant, parent, org).await?;
            if above.len() + 1 > tree::MAX_DEPTH {
                return Err(too_deep());
            }
        }
        transaction.insert(category.clone()).exec().await?;
        let texts = write_texts(transaction, tenant, principal, (category.id, org), texts).await?;
        let created = CategoryFull { category, texts };
        former::category(transaction, (tenant, &self.shops), None, Some(&created)).await?;
        versions::keep_category(transaction, tenant, None, Some(&created)).await?;
        self.record(transaction, tenant, principal, &created, |after| {
            CategoryCreated(Change::created(after))
        })
        .await?;
        Ok(created)
    }

    /// Một trang danh mục theo thứ tự hiển thị.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &CategoryFilter,
        page: &PageRequest,
    ) -> Result<Page<CategoryFull>, Error> {
        if filter.root && filter.parent_id.is_some() {
            return Err(Error::validation(vec![FieldError::new(
                "root",
                "conflict",
                "cannot be combined with `parent_id`",
            )]));
        }
        let scope = principal.scope(&CATALOG_READ, Category::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<Category>().filter(scope);
        if filter.root {
            find = find.filter(Category::PARENT_ID.is_null());
        }
        if let Some(parent) = filter.parent_id {
            find = find.filter(Category::PARENT_ID.eq(Some(parent)));
        }
        let page =
            find.page_by(Category::SORT_ORDER, |row| row.sort_order, Category::ID, page).await?;
        let mut texts = texts_of(&read, page.data.iter().map(|row| row.id)).await?;
        Ok(page.map(|category| {
            let texts = texts.remove(&category.id).unwrap_or_default();
            CategoryFull { category, texts }
        }))
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CategoryFull, Error> {
        let read = tenant.db().read();
        let found = load(&read, id).await?;
        scope::read(principal, &read, found.category.org_id, || not_found(id)).await?;
        Ok(found)
    }

    /// Sửa thứ tự, ẩn / hiện, chữ. Chuyển sang danh mục cha khác: [`move_to`](Self::move_to).
    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: CategoryChanges,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        let shop = self.shops.of(tenant).await?;
        let attempt = || self.update_once(tenant, principal, &shop, id, &changes, expected);
        tenant.db().write_with_retry(attempt).await
    }

    async fn update_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        id: Uuid,
        changes: &CategoryChanges,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        let transaction = tenant.db().begin_write().await?;
        let after = self
            .update_within(&transaction, tenant, principal, shop, id, changes, expected)
            .await?;
        transaction.commit().await?;
        if changes.visible.is_some() {
            self.images.settle_category_now(tenant, Actor::from(principal), id).await;
        }
        Ok(after)
    }

    /// Sửa trong transaction của bên gọi (nhập file). Không commit.
    #[allow(clippy::too_many_arguments)] // Đúng các tham số của `update_once`, thêm transaction.
    pub(crate) async fn update_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        id: Uuid,
        changes: &CategoryChanges,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        let before = self.lock_for_write(transaction, principal, id, expected).await?;
        let mut problems = Vec::new();
        check_sort_order(changes.sort_order, &mut problems);
        let texts = check_texts(&changes.upsert, &before.texts, &mut problems);
        let removed = check_removed(
            &changes.remove_locales,
            before.texts.iter().map(|text| text.locale.as_str()),
            texts.iter().map(|text| text.locale.as_str()),
            &mut problems,
        );
        fail_if(problems)?;
        ensure_enabled(shop, &texts, &before.texts)?;
        let gone: Vec<String> =
            removed.into_iter().chain(texts.iter().map(|text| text.locale.clone())).collect();
        if !gone.is_empty() {
            transaction
                .delete::<CategoryText>()
                .filter(CategoryText::CATEGORY_ID.eq(id))
                .filter(CategoryText::LOCALE.is_in(gone.clone()))
                .exec()
                .await?;
        }
        let mut kept: Vec<CategoryText> =
            before.texts.iter().filter(|text| !gone.contains(&text.locale)).cloned().collect();
        kept.extend(
            write_texts(transaction, tenant, principal, (id, before.category.org_id), texts)
                .await?,
        );
        kept.sort_by(|a, b| a.locale.cmp(&b.locale));
        let update = transaction
            .update::<Category>()
            .set(Category::SORT_ORDER, changes.sort_order.unwrap_or(before.category.sort_order))
            .set(Category::VISIBLE, changes.visible.unwrap_or(before.category.visible))
            .set(Category::SEARCH_KEY, finder::key_of(kept.iter().map(|text| text.name.as_str())))
            .set(Category::UPDATED_AT, Timestamp::now())
            .filter(Category::ID.eq(id));
        let category = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        if category.visible != before.category.visible {
            closing::queue_category(transaction, tenant, id).await?;
        }
        self.updated(transaction, tenant, principal, before, CategoryFull { category, texts: kept })
            .await
    }

    /// Đổi danh mục cha (`None`: lên gốc). Chặn vòng và quá [`tree::MAX_DEPTH`] cấp.
    pub(crate) async fn move_to(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        // Kẹt khoá với lệnh khác thì database huỷ một bên: chạy lại bên đó, từ đầu.
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let after =
                self.move_within(&transaction, tenant, principal, id, parent, expected).await?;
            self.recheck(&transaction, tenant).await?;
            transaction.commit().await?;
            Ok(after)
        };
        let after = tenant.db().write_with_retry(attempt).await?;
        self.images.settle_category_now(tenant, Actor::from(principal), id).await;
        Ok(after)
    }

    /// Dưới danh mục mới có thể có quy tắc khác, kể cả cấm bán: xét lại hàng đang bán. Gọi MỘT lần, ngay trước khi commit: khoá của job này
    /// chung cho cả khách trong một phút.
    pub(crate) async fn recheck(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
    ) -> Result<(), Error> {
        recheck_soon(&self.jobs, transaction, tenant).await
    }

    /// Đổi cha trong transaction của bên gọi (nhập file). Không commit; bên gọi phải gọi [`recheck`](Self::recheck).
    pub(crate) async fn move_within(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        parent: Option<Uuid>,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        tree::lock(transaction).await?;
        let before = self.lock_for_write(transaction, principal, id, expected).await?;
        let old = tree::with_ancestors(transaction, before.category.parent_id).await?;
        let new = tree::with_ancestors(transaction, parent).await?;
        let left = old.into_keys().filter(|above| !new.contains_key(above)).collect();
        ensure_may_leave(transaction, principal, left).await?;
        let labelled = Labelled::before(transaction, tenant, id).await?;
        if let Some(parent) = parent {
            let above = parent_path(transaction, tenant, parent, before.category.org_id).await?;
            if above.contains(&id) {
                return Err(Error::conflict(
                    "catalog.category_cycle",
                    "A category cannot go under itself or one of its subcategories.",
                ));
            }
            if above.len() + tree::height(transaction, id).await? > tree::MAX_DEPTH {
                return Err(too_deep());
            }
        }
        let update = transaction
            .update::<Category>()
            .set(Category::PARENT_ID, parent)
            .set(Category::UPDATED_AT, Timestamp::now())
            .filter(Category::ID.eq(id));
        let category = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        labelled.ensure_kept(transaction).await?;
        // Dưới cha mới nó có thể hết hiện, hay hiện lại.
        closing::queue_category(transaction, tenant, id).await?;
        let texts = before.texts.clone();
        self.updated(transaction, tenant, principal, before, CategoryFull { category, texts }).await
    }

    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || self.delete_once(tenant, principal, id, expected);
        tenant.db().write_with_retry(attempt).await?;
        let actor = Actor::from(principal);
        self.images.withdraw_now(tenant, actor, closing::CATEGORY_KIND, id).await;
        Ok(())
    }

    /// Một lượt xoá trong transaction của nó; chạy lại được.
    async fn delete_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        tree::lock(&transaction).await?;
        let before = self.lock_for_write(&transaction, principal, id, expected).await?;
        restrictions::ensure_none(&transaction, TargetKind::Category, id).await?;
        let children =
            transaction.find::<Category>().filter(Category::PARENT_ID.eq(Some(id))).count().await?;
        if children > 0 {
            return Err(Error::conflict(
                "catalog.category_has_children",
                "The category still has {count} subcategories; move or delete them first.",
            )
            .with_param("count", children));
        }
        let above = tree::with_ancestors(&transaction, before.category.parent_id).await?;
        let above = above.into_keys().collect();
        ensure_may_drop(&transaction, principal, id, above).await?;
        // Dòng danh mục đang bị khoá: lệnh đặt danh mục cho sản phẩm (khoá chia sẻ trên nó) phải chờ rồi thấy nó không còn.
        transaction.delete::<Category>().filter(Category::ID.eq(id)).exec().await?;
        transaction
            .delete::<CategoryText>()
            .filter(CategoryText::CATEGORY_ID.eq(id))
            .exec()
            .await?;
        transaction
            .delete::<ProductCategory>()
            .filter(ProductCategory::CATEGORY_ID.eq(id))
            .exec()
            .await?;
        // Hàng vừa được mở bán ngay trong lúc này.
        recheck_soon(&self.jobs, &transaction, tenant).await?;
        former::category(&transaction, (tenant, &self.shops), Some(&before), None).await?;
        versions::keep_category(&transaction, tenant, Some(&before), None).await?;
        self.record(&transaction, tenant, principal, &before, |before| {
            CategoryDeleted(Change::deleted(before))
        })
        .await?;
        transaction.commit().await
    }

    /// Khoá dòng danh mục, kiểm quyền quản lý ở nút của nó, rồi phiên bản.
    pub(crate) async fn lock_for_write(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<CategoryFull, Error> {
        transaction.find::<Category>().filter(Category::ID.eq(id)).for_update().one().await?;
        let found = load(transaction, id).await?;
        let org = found.category.org_id;
        scope::write(principal, transaction, &CATALOG_MANAGE, org, || not_found(id)).await?;
        if expected.is_some_and(|expected| expected != found.category.updated_at) {
            return Err(version::changed());
        }
        Ok(found)
    }

    pub(crate) async fn updated(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        before: CategoryFull,
        after: CategoryFull,
    ) -> Result<CategoryFull, Error> {
        former::category(transaction, (tenant, &self.shops), Some(&before), Some(&after)).await?;
        versions::keep_category(transaction, tenant, Some(&before), Some(&after)).await?;
        let before = snapshot(&before);
        self.record(transaction, tenant, principal, &after, |after| {
            CategoryUpdated(Change::updated(before, after))
        })
        .await?;
        Ok(after)
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        category: &CategoryFull,
        event: impl FnOnce(CategorySnapshot) -> E,
    ) -> Result<(), Error> {
        let subject = Some(format!("catalog.category:{}", category.category.id));
        let event = event(snapshot(category));
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

pub(crate) fn fail_if(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

pub(crate) fn check_sort_order(sort_order: Option<i32>, problems: &mut Vec<FieldError>) {
    if sort_order.is_some_and(|order| !(0..=SORT_ORDER_MAX).contains(&order)) {
        problems.push(
            FieldError::new("sort_order", "range", "must be 0 to {sort_order_max}")
                .with_param("sort_order_max", SORT_ORDER_MAX),
        );
    }
}

/// Ngôn ngữ của các bản dịch gửi lên: đúng dạng, mỗi ngôn ngữ một lần, không quá [`TEXTS_MAX`].
pub(crate) fn check_locales<'a>(
    locales: impl ExactSizeIterator<Item = &'a str>,
    problems: &mut Vec<FieldError>,
) -> Vec<String> {
    if locales.len() > TEXTS_MAX {
        problems.push(
            FieldError::new("translations", "length", "must have at most {texts_max} languages")
                .with_param("texts_max", TEXTS_MAX),
        );
    }
    let mut seen = HashSet::new();
    let checked = locales.map(canonical).inspect(|locale| {
        if !is_locale(locale) {
            problems.push(FieldError::new(
                "translations.locale",
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
        } else if !seen.insert(locale.clone()) {
            problems.push(FieldError::new(
                "translations.locale",
                "duplicate",
                "lists the same language twice",
            ));
        }
    });
    checked.collect()
}

/// Ngôn ngữ cần bỏ (dạng chuẩn): phải đang có, và sau khi bỏ còn ít nhất một ngôn ngữ.
pub(crate) fn check_removed<'a>(
    remove: &[String],
    existing: impl Iterator<Item = &'a str>,
    upsert: impl Iterator<Item = &'a str>,
    problems: &mut Vec<FieldError>,
) -> Vec<String> {
    let existing: HashSet<&str> = existing.collect();
    let upsert: HashSet<&str> = upsert.collect();
    let removed: Vec<String> = remove.iter().map(|locale| canonical(locale)).collect();
    if removed
        .iter()
        .any(|locale| !existing.contains(locale.as_str()) || upsert.contains(locale.as_str()))
    {
        problems.push(FieldError::new(
            "remove_locales",
            "not_found",
            "lists a language that has no text here, or one you also send",
        ));
    }
    let left = existing.iter().filter(|locale| !removed.iter().any(|gone| gone == *locale)).count();
    if left + upsert.len() == 0 {
        problems.push(FieldError::new("translations", "required", "needs at least one language"));
    }
    removed
}

fn check_texts(
    inputs: &[TextInput],
    existing: &[CategoryText],
    problems: &mut Vec<FieldError>,
) -> Vec<CheckedText> {
    if inputs.is_empty() && existing.is_empty() {
        problems.push(FieldError::new("translations", "required", "needs at least one language"));
    }
    let locales = check_locales(inputs.iter().map(|input| input.locale.as_str()), problems);
    let texts = inputs.iter().zip(locales).map(|(input, locale)| {
        let current = existing.iter().find(|text| text.locale == locale);
        let name = text::line("translations.name", &input.name, 1, NAME_MAX, problems);
        let kept = current.map(|current| current.slug.as_str());
        let slug = input.slug.as_deref().or(kept);
        let slug = text::slug("translations.slug", slug, &name, problems);
        let description = match (&input.description, current) {
            (None, Some(current)) => current.description.clone(),
            (given, _) => {
                let given = given.as_deref().unwrap_or_default();
                text::paragraphs("translations.description", given, DESCRIPTION_MAX, problems)
            }
        };
        let asked = AiLabel::check(input.ai_label.as_deref(), problems);
        CheckedText { locale, name, slug, description, kept: current.cloned(), asked }
    });
    texts.collect()
}

/// Ngôn ngữ mới phải đang bật; ngôn ngữ đã có thì sửa được cả khi khách vừa tắt nó.
fn ensure_enabled(
    shop: &Shop,
    texts: &[CheckedText],
    existing: &[CategoryText],
) -> Result<(), Error> {
    let refused = texts.iter().find(|text| {
        !shop.allows(&text.locale) && !existing.iter().any(|old| old.locale == text.locale)
    });
    refused.map_or(Ok(()), |text| Err(shop.not_allowed(&text.locale)))
}

async fn write_texts(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    (category_id, org): (Uuid, Uuid),
    mut texts: Vec<CheckedText>,
) -> Result<Vec<CategoryText>, Error> {
    // Thứ tự cố định: hai lệnh cùng slug ở hai ngôn ngữ không chờ vòng nhau trên index duy nhất.
    texts.sort_by(|a, b| a.locale.cmp(&b.locale));
    let mut rows = Vec::with_capacity(texts.len());
    for text in texts {
        let kept = text.kept.as_ref();
        let before = kept.map_or(AiLabel::None, |kept| AiLabel::stored(&kept.ai_label));
        // Gửi lại y như cũ không phải là viết.
        let writes = kept.is_none_or(|kept| {
            (&kept.name, &kept.slug, &kept.description)
                != (&text.name, &text.slug, &text.description)
        });
        let at = (category_id, org);
        let label =
            ai_label::settled(transaction, principal, at, before, text.asked, writes).await?;
        let twin = || twin_id::of("catalog_category_text", category_id, &text.locale);
        let row = CategoryText {
            // Giữ qua mọi lần sửa, và suy ra được: xem `twin_id.rs`.
            id: kept.map_or_else(twin, |kept| kept.id),
            tenant_id: TenantKey::new(tenant.id()),
            category_id,
            locale: text.locale,
            name: text.name,
            slug: text.slug,
            description: text.description,
            meta_title: kept.map(|kept| kept.meta_title.clone()).unwrap_or_default(),
            meta_description: kept.map(|kept| kept.meta_description.clone()).unwrap_or_default(),
            canonical_url: kept.map(|kept| kept.canonical_url.clone()).unwrap_or_default(),
            noindex: kept.is_some_and(|kept| kept.noindex),
            image_alt: kept.map(|kept| kept.image_alt.clone()).unwrap_or_default(),
            ai_label: label.as_str().to_owned(),
        };
        // Index duy nhất quyết slug trùng, không phải câu đọc trước.
        transaction.insert(row.clone()).exec().await.map_err(|error| {
            if !is_unique_violation(&error) {
                return error;
            }
            Error::conflict(
                "catalog.category_slug_taken",
                "Another category already uses the slug `{slug}` in language `{locale}`.",
            )
            .with_param("slug", &row.slug)
            .with_param("locale", &row.locale)
        })?;
        rows.push(row);
    }
    Ok(rows)
}

/// Từ gốc xuống danh mục cha `parent` của một danh mục ở nút `org`. Cha không có, hay ở nhánh khác: lỗi đầu vào như nhau.
async fn parent_path(
    transaction: &TenantTx,
    tenant: &TenantContext,
    parent: Uuid,
    org: Uuid,
) -> Result<Vec<Uuid>, Error> {
    let missing = || {
        Error::validation(vec![FieldError::new(
            "parent_id",
            "not_found",
            "must be the id of a category you can use",
        )])
    };
    let known = tree::with_ancestors(transaction, [parent]).await?;
    let path = tree::path(&known, parent).ok_or_else(missing)?;
    let owner = known.get(&parent).map(|row| row.org_id).unwrap_or_default();
    if owner != org && !scope::chain(transaction, tenant, org).await?.contains(&owner) {
        return Err(missing());
    }
    Ok(path.into_iter().map(|row| row.id).collect())
}

pub(crate) async fn load<D: Queries + Sync>(db: &D, id: Uuid) -> Result<CategoryFull, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let found = db.find::<Category>().filter(Category::ID.eq(id)).one().await?;
    let category = found.ok_or_else(|| not_found(id))?;
    let texts = texts_of(db, [id]).await?.remove(&id).unwrap_or_default();
    Ok(CategoryFull { category, texts })
}

/// Chữ của các danh mục `ids`, gom theo danh mục, sắp theo ngôn ngữ. Một truy vấn.
pub(crate) async fn texts_of<D: Queries + Sync>(
    db: &D,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<CategoryText>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let mut grouped: HashMap<Uuid, Vec<CategoryText>> = HashMap::new();
    if ids.is_empty() {
        return Ok(grouped);
    }
    let find = db.find::<CategoryText>().filter(CategoryText::CATEGORY_ID.is_in(ids));
    for row in find.order_asc(CategoryText::LOCALE).all().await? {
        grouped.entry(row.category_id).or_default().push(row);
    }
    Ok(grouped)
}

fn snapshot(full: &CategoryFull) -> CategorySnapshot {
    let names = full.texts.iter().map(|text| NameSnapshot {
        locale: text.locale.clone(),
        name: text.name.clone(),
        slug: text.slug.clone(),
        ai_label: text.ai_label.clone(),
    });
    CategorySnapshot {
        org_id: full.category.org_id,
        parent_id: full.category.parent_id,
        sort_order: full.category.sort_order,
        visible: full.category.visible,
        names: names.collect(),
    }
}

// `code` là hợp đồng với client và là i18n key; bản tiếng Việt ở `locales/vi.json`, mô tả ở `ERRORS.md`.
pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.category_not_found", "There is no category `{id}`.")
        .with_param("id", id)
}

fn too_deep() -> Error {
    Error::conflict(
        "catalog.category_too_deep",
        "Categories can be at most {max_depth} levels deep.",
    )
    .with_param("max_depth", tree::MAX_DEPTH)
}
