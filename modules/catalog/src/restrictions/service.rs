//! Ẩn, gỡ ẩn, đọc sổ, xoá nguyên văn trong sổ. Luật nằm ở đây; `http.rs` và `tools.rs` chỉ gọi vào.
//!
//! Ẩn và gỡ ẩn khoá dòng của thứ bị ẩn trước, ghi sổ sau: lệnh mở bán, xoá cùng lúc phải chờ rồi thấy sổ (`super::is_hidden`).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Event, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use content::api::{TakedownRequest, check_erase_reason, check_lift, ensure_lift_basis};
use modules_common::caller;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::entity::{Restriction, RestrictionContent, TargetKind};
use super::events::{
    CategoryRestricted, CategoryRestrictionLifted, CategoryVisibilityChanged, ProductRestricted,
    ProductRestrictionLifted, ProductVisibilityChanged, RestrictionEvidenceErased,
    RestrictionSnapshot, order_subject,
};
use super::is_hidden;
use crate::categories::{self, CategoryFull};
use crate::config::{Shop, Shops};
use crate::entity::{Category, Product};
use crate::events::product_subject;
use crate::images::ProductImages;
use crate::options::{from_json, to_json};
use crate::permissions::{
    CATALOG_DOCUMENTS_READ, CATALOG_READ, CATALOG_RESTRICTIONS_LIFT, CATALOG_RESTRICTIONS_MANAGE,
};
use crate::products::{self, ProductFull, assemble_one};
use crate::seo::former;
use crate::versions::snapshot::{
    self, CategoryVersionContent, ProductVersionContent, ProductVersionLabel,
};
use crate::{closing, scope};

/// Thứ sắp bị ẩn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target {
    Product(Uuid),
    Category(Uuid),
}

impl Target {
    pub(crate) fn kind(self) -> TargetKind {
        match self {
            Target::Product(_) => TargetKind::Product,
            Target::Category(_) => TargetKind::Category,
        }
    }

    pub(crate) fn id(self) -> Uuid {
        match self {
            Target::Product(id) | Target::Category(id) => id,
        }
    }

    fn stored(row: &Restriction) -> Target {
        if row.target_kind == TargetKind::Product.as_str() {
            Target::Product(row.target_id)
        } else {
            Target::Category(row.target_id)
        }
    }

    fn not_found(self) -> Error {
        match self {
            Target::Product(id) => products::not_found(id),
            Target::Category(id) => categories::not_found(id),
        }
    }
}

/// Nguyên văn thứ đang công khai lúc ẩn, để làm chứng cứ: cùng dạng với bản đã đăng (`versions/snapshot.rs`). Chép riêng thay vì trỏ tới bản đã
/// đăng, vì hai thứ có hạn giữ khác nhau.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Evidence {
    pub label: Option<ProductVersionLabel>,
    pub product: Option<ProductVersionContent>,
    pub category: Option<CategoryVersionContent>,
}

/// Dòng bị ẩn, đã khoá.
enum Locked {
    Product(Box<ProductFull>),
    Category(CategoryFull),
}

impl Locked {
    fn org(&self) -> Uuid {
        match self {
            Locked::Product(full) => full.product.org_id,
            Locked::Category(full) => full.category.org_id,
        }
    }

    fn version(&self) -> Timestamp {
        match self {
            Locked::Product(full) => full.product.updated_at,
            Locked::Category(full) => full.category.updated_at,
        }
    }

    /// Người đọc đã từng thấy nó: từng mở bán, hay (danh mục) đang để hiện. Danh mục trên nó đang ẩn thì vẫn tính, vì trước đó nó có thể đã
    /// có trang: chứng cứ không được thiếu.
    fn published(&self) -> bool {
        match self {
            Locked::Product(full) => full.product.first_active_at.is_some(),
            Locked::Category(full) => full.category.visible,
        }
    }

    fn slugs(&self) -> BTreeMap<String, String> {
        match self {
            Locked::Product(full) => {
                full.texts.iter().map(|one| (one.locale.clone(), one.slug.clone())).collect()
            }
            Locked::Category(full) => {
                full.texts.iter().map(|one| (one.locale.clone(), one.slug.clone())).collect()
            }
        }
    }

    /// Tên ở ngôn ngữ mặc định, không có thì ngôn ngữ đầu.
    fn name(&self, shop: &Shop) -> String {
        let names: Vec<(&String, &String)> = match self {
            Locked::Product(full) => {
                full.texts.iter().map(|one| (&one.locale, &one.name)).collect()
            }
            Locked::Category(full) => {
                full.texts.iter().map(|one| (&one.locale, &one.name)).collect()
            }
        };
        let own = names.iter().find(|(locale, _)| **locale == shop.default_locale);
        own.or(names.first()).map(|(_, name)| (*name).clone()).unwrap_or_default()
    }

    fn pictures(&self) -> Vec<Uuid> {
        match self {
            Locked::Product(full) => full.image_file_ids.clone(),
            Locked::Category(full) => full.category.image_file_id.into_iter().collect(),
        }
    }
}

/// Lọc sổ.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RestrictionFilter {
    pub product_id: Option<Uuid>,
    pub category_id: Option<Uuid>,
    /// `true`: chỉ lệnh chưa gỡ; `false`: chỉ lệnh đã gỡ.
    pub active: Option<bool>,
}

/// Lệnh ẩn sau một việc.
#[derive(Debug, Clone)]
pub(crate) struct Restricted {
    pub restriction: Restriction,
    /// Nó còn bị ẩn ở mọi website không (còn lệnh khác chưa gỡ).
    pub still_hidden: bool,
    /// Ảnh của nó mà ai có địa chỉ vẫn mở được sau lệnh ẩn: (id file, địa chỉ).
    pub visible_images: Vec<(Uuid, String)>,
}

pub(crate) struct RestrictionService {
    pub(super) outbox: Outbox,
    pub(super) shops: Shops,
    pub(super) images: ProductImages,
}

impl RestrictionService {
    /// Ẩn `target`. `org`: nơi áp dụng, là nút của nó (bỏ trống) hay một nút dưới. Cần `catalog.restrictions.manage` và `catalog.read` ở nơi
    /// áp dụng. `expected`: phiên bản của thứ bị ẩn (`If-Match`). Hàng nháp cũng ẩn được: chặn nó được mở bán.
    pub(crate) async fn restrict(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: Target,
        org: Option<Uuid>,
        input: TakedownRequest,
        expected: Option<Timestamp>,
    ) -> Result<Restricted, Error> {
        let now = Timestamp::now();
        let input = input.check(now)?;
        let shop = self.shops.of(tenant).await?;
        let transaction = tenant.db().begin_write().await?;
        let locked = lock(&transaction, target).await?.ok_or_else(|| target.not_found())?;
        let (own, at) = (locked.org(), org.unwrap_or(locked.org()));
        let whole = at == own;
        let hidden = || target.not_found();
        scope::duty(principal, &transaction, &CATALOG_RESTRICTIONS_MANAGE, at, hidden).await?;
        if !whole {
            // Người ở một chi nhánh ẩn hàng chung khỏi website của mình mà không cần đọc được nút trên, nên chỉ với thứ website của họ đang cho
            // thấy: không thì dò được hàng chưa ra mắt.
            let unit = OrgId::from_uuid(at);
            let known = OrgTree::contains(&transaction, tenant.id(), unit).await?;
            let below = known && scope::chain(&transaction, tenant, at).await?.contains(&own);
            let shown = match &locked {
                Locked::Product(_) => locked.published(),
                Locked::Category(full) => {
                    locked.published()
                        && former::above_visible(&transaction, full.category.parent_id).await?
                }
            };
            if !below || !shown {
                scope::read(principal, &transaction, own, hidden).await?;
                return Err(Error::validation(vec![FieldError::new(
                    "org_id",
                    "not_below",
                    "must be the unit of the product or category, or, once buyers have seen it, a unit below that one",
                )]));
            }
        }
        if expected.is_some_and(|expected| expected != locked.version()) {
            return Err(version::changed());
        }
        let evidence = match (&locked, locked.published()) {
            (_, false) => None,
            (Locked::Product(full), true) => {
                let one = std::slice::from_ref(full.as_ref());
                let taken = snapshot::products(&transaction, tenant, &shop, one).await?;
                let taken = taken.into_iter().next();
                taken.map(|(_, (label, product))| Evidence {
                    label: Some(label),
                    product: Some(product),
                    category: None,
                })
            }
            (Locked::Category(full), true) => {
                Some(Evidence { category: Some(snapshot::category(full)), ..Evidence::default() })
            }
        };
        let slugs = if locked.published() { locked.slugs() } else { BTreeMap::new() };
        let row = Restriction {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: at,
            whole,
            target_kind: target.kind().as_str().to_owned(),
            target_id: target.id(),
            source: input.source.as_str().to_owned(),
            urgent: input.source.urgent(),
            reason: input.reason,
            basis: input.basis,
            authority: input.authority,
            channel: input.channel,
            reference: input.reference,
            note: input.note,
            received_at: input.received_at,
            due_at: input.due_at,
            restricted_by: principal.user_id(),
            restricted_by_kind: caller::kind(principal).as_str().to_owned(),
            created_at: now,
            name: locked.name(&shop),
            slugs: to_json(&slugs)?,
            lifted_at: None,
            lifted_by: None,
            lifted_by_kind: None,
            lift_reason: None,
            lift_basis: None,
            content_erased_at: None,
            content_erased_by: None,
            content_erased_by_kind: None,
            erase_reason: None,
        };
        transaction.insert(row.clone()).exec().await?;
        if let Some(evidence) = &evidence {
            transaction
                .update::<RestrictionContent>()
                .set(RestrictionContent::CONTENT, Some(to_json(evidence)?))
                .filter(RestrictionContent::ID.eq(row.id))
                .exec()
                .await?;
        }
        let snapshot = RestrictionSnapshot::of(&row, slugs, true);
        match target {
            Target::Product(_) => {
                self.record(&transaction, tenant, principal, row.id, &ProductRestricted(snapshot))
                    .await?;
            }
            Target::Category(_) => {
                self.record(&transaction, tenant, principal, row.id, &CategoryRestricted(snapshot))
                    .await?;
            }
        }
        self.visibility_changed(&transaction, tenant, &locked).await?;
        queue_files(&transaction, tenant, target).await?;
        let still_hidden = whole || is_hidden(&transaction, target.id()).await?;
        transaction.commit().await?;
        tracing::info!(restriction_id = %row.id, target = %target.id(), kind = target.kind().as_str(), source = %row.source, whole, "hidden for legal reasons");
        let visible_images =
            self.settle_files(tenant, principal, target, locked.pictures(), whole).await;
        Ok(Restricted { restriction: row, still_hidden, visible_images })
    }

    /// Gỡ lệnh ẩn `id`. Cần `catalog.restrictions.lift` và `catalog.read` ở nơi lệnh áp dụng. `expected`: phiên bản của THỨ bị ẩn.
    pub(crate) async fn lift(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        reason: &str,
        basis: Option<String>,
        expected: Option<Timestamp>,
    ) -> Result<Restricted, Error> {
        let (reason, basis) = check_lift(reason, basis)?;
        let hidden = || not_found(id);
        let read = tenant.db().read_latest();
        let found = read.find::<Restriction>().filter(Restriction::ID.eq(id)).one().await?;
        let target = Target::stored(&found.ok_or_else(hidden)?);
        let transaction = tenant.db().begin_write().await?;
        // Khoá thứ bị ẩn trước, đọc lệnh sau: hai người gỡ cùng lúc thì người sau thấy lệnh đã gỡ.
        let locked = lock(&transaction, target).await?;
        let row = lock_row(&transaction, id).await?;
        scope::duty(principal, &transaction, &CATALOG_RESTRICTIONS_LIFT, row.org_id, hidden)
            .await?;
        if row.lifted_at.is_some() {
            return Err(already_lifted(id));
        }
        let version = locked.as_ref().map(Locked::version);
        if expected.is_some_and(|expected| version.is_some_and(|version| version != expected)) {
            return Err(version::changed());
        }
        ensure_lift_basis(&row.source, basis.as_deref())?;
        let row = transaction
            .update::<Restriction>()
            .set(Restriction::LIFTED_AT, Some(Timestamp::now()))
            .set(Restriction::LIFTED_BY, Some(principal.user_id()))
            .set(Restriction::LIFTED_BY_KIND, Some(caller::kind(principal).as_str().to_owned()))
            .set(Restriction::LIFT_REASON, Some(reason))
            .set(Restriction::LIFT_BASIS, basis)
            .filter(Restriction::ID.eq(id))
            .returning()
            .await?;
        let row = row.into_iter().next().ok_or_else(hidden)?;
        let still_hidden = is_hidden(&transaction, target.id()).await?;
        let snapshot = RestrictionSnapshot::of(&row, from_json(&row.slugs)?, still_hidden);
        match target {
            Target::Product(_) => {
                let event = ProductRestrictionLifted(snapshot);
                self.record(&transaction, tenant, principal, id, &event).await?;
            }
            Target::Category(_) => {
                let event = CategoryRestrictionLifted(snapshot);
                self.record(&transaction, tenant, principal, id, &event).await?;
            }
        }
        // Thứ bị ẩn đã xoá thì không còn gì để hiện lại.
        if let Some(locked) = &locked {
            self.visibility_changed(&transaction, tenant, locked).await?;
        }
        queue_files(&transaction, tenant, target).await?;
        transaction.commit().await?;
        tracing::info!(restriction_id = %id, target = %target.id(), still_hidden, "legal restriction lifted");
        self.settle_files(tenant, principal, target, Vec::new(), false).await;
        Ok(Restricted { restriction: row, still_hidden, visible_images: Vec::new() })
    }

    /// Xoá hẳn nguyên văn (và tên, slug) giữ trong lệnh `id`, trước hạn: người bị xâm phạm đòi huỷ bỏ, hay chủ dữ liệu cá nhân đòi xoá. Chỉ
    /// sau khi đã gỡ ẩn: trước đó là chứng cứ. Đã xoá rồi thì không đổi gì. Tên người đứng tên giấy tờ mà chứng cứ trỏ tới nằm ở bảng riêng, có khi hàng
    /// khác còn cần: `VersionService::erase_holder` xoá theo yêu cầu, job dọn xoá khi hết hạn.
    pub(crate) async fn erase_content(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        why: &str,
    ) -> Result<Restriction, Error> {
        let why = check_erase_reason(why)?;
        let hidden = || not_found(id);
        let transaction = tenant.db().begin_write().await?;
        let row = lock_row(&transaction, id).await?;
        scope::duty(principal, &transaction, &CATALOG_RESTRICTIONS_LIFT, row.org_id, hidden)
            .await?;
        if row.content_erased_at.is_some() {
            transaction.rollback().await?;
            return Ok(row);
        }
        if row.lifted_at.is_none() {
            return Err(still_active(id));
        }
        transaction
            .update::<RestrictionContent>()
            .set(RestrictionContent::CONTENT, None)
            .filter(RestrictionContent::ID.eq(id))
            .exec()
            .await?;
        let kind = caller::kind(principal).as_str().to_owned();
        let after = transaction
            .update::<Restriction>()
            .set(Restriction::NAME, String::new())
            .set(Restriction::SLUGS, "{}".to_owned())
            .set(Restriction::CONTENT_ERASED_AT, Some(Timestamp::now()))
            .set(Restriction::CONTENT_ERASED_BY, Some(principal.user_id()))
            .set(Restriction::CONTENT_ERASED_BY_KIND, Some(kind))
            .set(Restriction::ERASE_REASON, Some(why))
            .filter(Restriction::ID.eq(id))
            .returning()
            .await?;
        let after = after.into_iter().next().ok_or_else(hidden)?;
        let event = RestrictionEvidenceErased {
            org_id: after.org_id,
            restriction_id: id,
            target_kind: after.target_kind.clone(),
            target_id: after.target_id,
        };
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await?;
        tracing::info!(restriction_id = %id, "evidence of a restriction erased");
        Ok(after)
    }

    /// Sổ trong phạm vi của người gọi, mới nhất trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: RestrictionFilter,
        page: &PageRequest,
    ) -> Result<Page<Restriction>, Error> {
        let read = tenant.db().read();
        let mut find = read.find::<Restriction>().filter(ledger_scope(principal)?);
        for (kind, id) in
            [(TargetKind::Product, filter.product_id), (TargetKind::Category, filter.category_id)]
        {
            if let Some(id) = id {
                find = find.filter(Restriction::TARGET_ID.eq(id));
                find = find.filter(Restriction::TARGET_KIND.eq(kind.as_str().to_owned()));
            }
        }
        match filter.active {
            Some(true) => find = find.filter(Restriction::LIFTED_AT.is_null()),
            Some(false) => find = find.filter(Restriction::LIFTED_AT.is_not_null()),
            None => {}
        }
        find.page(Restriction::ID, page).await
    }

    /// Lệnh `id` kèm nguyên văn (`None`: lúc đó chưa công khai, hay đã xoá), và có giấy tờ nào bị bỏ vì người gọi không được xem.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<(Restriction, Option<Evidence>, bool), Error> {
        let hidden = || not_found(id);
        let read = tenant.db().read_latest();
        let found = read.find::<Restriction>().filter(Restriction::ID.eq(id)).one().await?;
        let found = found.ok_or_else(hidden)?;
        let org = found.org_id;
        // Như danh sách: `catalog.read`, và một trong hai quyền về lệnh ẩn, ở nơi lệnh áp dụng.
        scope::read(principal, &read, org, hidden).await?;
        let manage = &CATALOG_RESTRICTIONS_MANAGE;
        if principal.require_at(&read, manage, scope::target(org)).await.is_err() {
            scope::duty(principal, &read, &CATALOG_RESTRICTIONS_LIFT, org, hidden).await?;
        }
        let find = read.find::<RestrictionContent>().filter(RestrictionContent::ID.eq(id));
        let content = find.one().await?.and_then(|row| row.content);
        let mut evidence: Option<Evidence> = content.map(|json| from_json(&json)).transpose()?;
        // Giấy tờ thì như khi đọc bản đã đăng (`versions/read.rs`): cần thêm quyền xem giấy tờ.
        let at = scope::target(org);
        let may = principal.require_at(&read, &CATALOG_DOCUMENTS_READ, at).await.is_ok();
        let mut documents_hidden = false;
        if let Some(label) = evidence.as_mut().and_then(|one| one.label.as_mut()).filter(|_| !may) {
            documents_hidden = !label.documents.is_empty();
            label.documents.clear();
        }
        Ok((found, evidence, documents_hidden))
    }

    /// Event về lệnh `order`.
    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        order: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let (actor, subject) = (Actor::from(principal), order_subject(order));
        self.outbox.record(transaction, tenant, actor, subject, event).await
    }

    /// Event về chính sản phẩm, danh mục vừa bị ẩn hay thôi ẩn ở đâu đó. Người làm là hệ thống: ai xem được nó cũng thấy event này.
    async fn visibility_changed(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        locked: &Locked,
    ) -> Result<(), Error> {
        let (org_id, actor) = (locked.org(), Actor::system());
        match locked {
            Locked::Product(full) => {
                let product_id = full.product.id;
                let event = ProductVisibilityChanged { org_id, product_id };
                let subject = product_subject(product_id);
                self.outbox.record(transaction, tenant, actor, subject, &event).await
            }
            Locked::Category(full) => {
                let category_id = full.category.id;
                let event = CategoryVisibilityChanged { org_id, category_id };
                let subject = Some(format!("{}:{category_id}", closing::CATEGORY_KIND));
                self.outbox.record(transaction, tenant, actor, subject, &event).await
            }
        }
    }

    /// Đóng hay mở ảnh theo tình trạng mới; trả ảnh nào trong `pictures` vẫn mở được dù thứ đó đã bị ẩn ở mọi nơi (`whole`): bản ghi khác còn
    /// dùng. Ẩn ở một nút dưới thì mọi ảnh còn mở, vì website khác còn hiện chúng.
    async fn settle_files(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        target: Target,
        pictures: Vec<Uuid>,
        whole: bool,
    ) -> Vec<(Uuid, String)> {
        let actor = Actor::from(principal);
        let stopped = match target {
            Target::Product(id) => self.images.settle_product_now(tenant, actor, id).await,
            Target::Category(id) => {
                self.images.settle_category_now(tenant, actor, id).await;
                Vec::new()
            }
        };
        let open = self.images.public(tenant, pictures).await.unwrap_or_else(|error| {
            tracing::warn!(target = %target.id(), %error, "pictures of a hidden page that are still public not read");
            Default::default()
        });
        // `files` có thể trả lời từ bản sao trễ: ảnh vừa đóng thì không kể.
        let open = open.into_iter().filter(|(id, _)| !(whole && stopped.contains(id)));
        let mut open: Vec<(Uuid, String)> = open.map(|(id, file)| (id, file.url)).collect();
        open.sort_unstable();
        open
    }
}

async fn queue_files(
    transaction: &TenantTx,
    tenant: &TenantContext,
    target: Target,
) -> Result<(), Error> {
    match target {
        Target::Product(id) => closing::queue_product(transaction, tenant, id).await,
        Target::Category(id) => closing::queue_category(transaction, tenant, id).await,
    }
}

async fn lock(transaction: &TenantTx, target: Target) -> Result<Option<Locked>, Error> {
    Ok(match target {
        Target::Product(id) => {
            let find = transaction.find::<Product>().filter(Product::ID.eq(id)).for_update();
            let Some(product) = find.one().await? else { return Ok(None) };
            Some(Locked::Product(Box::new(assemble_one(transaction, product).await?)))
        }
        Target::Category(id) => {
            let find = transaction.find::<Category>().filter(Category::ID.eq(id)).for_update();
            if find.one().await?.is_none() {
                return Ok(None);
            }
            Some(Locked::Category(categories::load(transaction, id).await?))
        }
    })
}

async fn lock_row(transaction: &TenantTx, id: Uuid) -> Result<Restriction, Error> {
    let find = transaction.find::<Restriction>().filter(Restriction::ID.eq(id));
    find.for_update().one().await?.ok_or_else(|| not_found(id))
}

/// Dòng sổ người gọi đọc được: `catalog.read` VÀ (quyền ẩn HAY quyền gỡ ẩn) ở nơi lệnh áp dụng. Thiếu hẳn một vế: 403.
fn ledger_scope(principal: &Principal) -> Result<Cond<Restriction>, Error> {
    const NO_OWNER: Option<Col<Restriction, Uuid>> = None;
    let readable = principal.scope(&CATALOG_READ, Restriction::ORG_ID, NO_OWNER)?;
    let manage = principal.scope(&CATALOG_RESTRICTIONS_MANAGE, Restriction::ORG_ID, NO_OWNER);
    let lift = principal.scope(&CATALOG_RESTRICTIONS_LIFT, Restriction::ORG_ID, NO_OWNER);
    let either = match (manage, lift) {
        (Ok(manage), Ok(lift)) => Cond::any().with(manage).with(lift),
        (Ok(one), Err(_)) | (Err(_), Ok(one)) => one,
        (Err(error), Err(_)) => return Err(error),
    };
    Ok(Cond::all().with(readable).with(either))
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.restriction_not_found", "There is no restriction `{id}`.")
        .with_param("id", id)
}

fn already_lifted(id: Uuid) -> Error {
    Error::conflict("catalog.restriction_lifted", "Restriction `{id}` was already lifted.")
        .with_param("id", id)
}

fn still_active(id: Uuid) -> Error {
    Error::conflict(
        "catalog.restriction_active",
        "Restriction `{id}` is still in force, so its evidence must be kept; lift it first.",
    )
    .with_param("id", id)
}
