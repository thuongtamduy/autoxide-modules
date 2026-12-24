//! Quản lý bộ sưu tập. Luật nằm ở đây; `http.rs` và tool MCP chỉ gọi vào. Cần `catalog.manage` ở nút của bộ, như danh mục.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    AcceptedBy, Col, Queries, Tenant, TenantKey, TenantTx, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use super::entity::{Collection, CollectionProduct, CollectionText};
use super::events::{CollectionCreated, CollectionDeleted, CollectionSnapshot, CollectionUpdated};
use super::rules::{self, Rules, RulesInput};
use crate::ai_label::{self, AiLabel};
use crate::categories::{NAME_MAX, check_locales, check_removed, check_sort_order, fail_if};
use crate::config::{Shop, Shops};
use crate::events::NameSnapshot;
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::products_check as check;
use crate::products_edit::Patch;
use crate::seo::{former, meta};
use crate::{options, related, scope, text};

const DESCRIPTION_MAX: usize = 2000;
/// Số sản phẩm chọn tay tối đa.
pub(crate) const PRODUCTS_MAX: usize = 500;

const NO_OWNER: Option<Col<Collection, Uuid>> = None;

/// Bộ sưu tập kèm mọi phần của nó.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CollectionFull {
    pub row: Collection,
    /// Điều kiện; `None`: chọn tay.
    pub rules: Option<Rules>,
    /// Sắp theo ngôn ngữ.
    pub texts: Vec<CollectionText>,
    /// Sản phẩm chọn tay, theo thứ tự hiển thị. Danh sách thì để trống.
    pub product_ids: Vec<Uuid>,
}

impl CollectionFull {
    fn new(row: Collection, texts: Vec<CollectionText>) -> Result<Self, Error> {
        let rules = row.rules.as_deref().map(Rules::read).transpose()?;
        Ok(CollectionFull { row, rules, texts, product_ids: Vec::new() })
    }

    /// Người đọc mở được (hay từng mở được) trang của nó: để biết địa chỉ cũ của nó có cần chuyển hướng.
    pub(crate) fn has_been_shown(&self) -> bool {
        self.row.visible && self.row.starts_at.is_none_or(|at| at <= Timestamp::now())
    }
}

/// Chữ ở một ngôn ngữ, chưa kiểm. `None`: khi sửa là giữ nguyên.
#[derive(Debug, Clone, Default)]
pub(crate) struct TextInput {
    pub locale: String,
    pub name: String,
    pub slug: Option<String>,
    pub description: Option<String>,
    pub meta_title: Option<String>,
    pub meta_description: Option<String>,
    pub noindex: Option<bool>,
    /// Nhãn AI đặt tay (`ai_label.rs`).
    pub ai_label: Option<String>,
}

/// Chữ đã kiểm, và nhãn AI người gọi đặt.
struct CheckedText {
    row: CollectionText,
    asked: Option<AiLabel>,
}

#[derive(Debug, Clone)]
pub(crate) struct NewCollection {
    pub org_id: Option<Uuid>,
    pub rules: Option<RulesInput>,
    pub visible: bool,
    pub starts_at: Option<Timestamp>,
    pub ends_at: Option<Timestamp>,
    pub sort_order: i32,
    pub texts: Vec<TextInput>,
    pub product_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CollectionChanges {
    /// `Some(None)`: thôi dùng điều kiện, trở về danh sách chọn tay.
    pub rules: Patch<RulesInput>,
    pub visible: Option<bool>,
    pub starts_at: Patch<Timestamp>,
    pub ends_at: Patch<Timestamp>,
    pub sort_order: Option<i32>,
    pub upsert: Vec<TextInput>,
    pub remove_locales: Vec<String>,
    /// Thay cả danh sách chọn tay.
    pub product_ids: Option<Vec<Uuid>>,
}

pub(crate) struct CollectionService {
    outbox: Outbox,
    shops: Shops,
}

impl CollectionService {
    pub(crate) fn new(outbox: Outbox, shops: Shops) -> Self {
        CollectionService { outbox, shops }
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewCollection,
    ) -> Result<CollectionFull, Error> {
        let shop = self.shops.of(tenant).await?;
        let attempt = || self.create_once(tenant, principal, &shop, input.clone());
        tenant.db().write_with_retry(attempt).await
    }

    async fn create_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        input: NewCollection,
    ) -> Result<CollectionFull, Error> {
        let transaction = tenant.db().begin_write().await?;
        let org = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(&transaction, &CATALOG_MANAGE).await?.as_uuid(),
        };
        principal.require_write_at(&transaction, &CATALOG_MANAGE, scope::target(org)).await?;
        let now = Timestamp::now();
        let row = Collection {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            rules: None,
            visible: input.visible,
            starts_at: None,
            ends_at: None,
            sort_order: input.sort_order,
            created_at: now,
            updated_at: now,
        };
        // Tạo là sửa một bộ trống: cùng một đường kiểm và ghi.
        let mut full =
            CollectionFull { row, rules: None, texts: Vec::new(), product_ids: Vec::new() };
        let changes = CollectionChanges {
            rules: input.rules.map(Some),
            visible: Some(input.visible),
            starts_at: Some(input.starts_at),
            ends_at: Some(input.ends_at),
            sort_order: Some(input.sort_order),
            upsert: input.texts,
            remove_locales: Vec::new(),
            product_ids: Some(input.product_ids),
        };
        let texts = check_changes(shop, &mut full, &changes)?;
        transaction.insert(full.row.clone()).exec().await?;
        write_parts(&transaction, tenant, principal, &mut full, None, &changes, texts).await?;
        former::collection(&transaction, None, Some(&full)).await?;
        let event = CollectionCreated(Change::created(snapshot(&full)));
        self.record(&transaction, tenant, principal, full.row.id, &event).await?;
        transaction.commit().await?;
        Ok(full)
    }

    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: CollectionChanges,
        expected: Option<Timestamp>,
    ) -> Result<CollectionFull, Error> {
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
        changes: &CollectionChanges,
        expected: Option<Timestamp>,
    ) -> Result<CollectionFull, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_for_write(&transaction, principal, id, expected).await?;
        let mut after = before.clone();
        let texts = check_changes(shop, &mut after, changes)?;
        write_parts(&transaction, tenant, principal, &mut after, Some(&before), changes, texts)
            .await?;
        if after == before {
            transaction.rollback().await?;
            return Ok(before);
        }
        let row = &after.row;
        let update = transaction
            .update::<Collection>()
            .set(Collection::RULES, row.rules.clone())
            .set(Collection::VISIBLE, row.visible)
            .set(Collection::STARTS_AT, row.starts_at)
            .set(Collection::ENDS_AT, row.ends_at)
            .set(Collection::SORT_ORDER, row.sort_order)
            .set(Collection::UPDATED_AT, Timestamp::now())
            .filter(Collection::ID.eq(id));
        after.row = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        former::collection(&transaction, Some(&before), Some(&after)).await?;
        let event = CollectionUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_for_write(&transaction, principal, id, expected).await?;
        let products = CollectionProduct::COLLECTION_ID.eq(id);
        transaction.delete::<CollectionProduct>().filter(products).exec().await?;
        let texts = CollectionText::COLLECTION_ID.eq(id);
        transaction.delete::<CollectionText>().filter(texts).exec().await?;
        transaction.delete::<Collection>().filter(Collection::ID.eq(id)).exec().await?;
        former::collection(&transaction, Some(&before), None).await?;
        let event = CollectionDeleted(Change::deleted(snapshot(&before)));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await
    }

    /// Một trang bộ sưu tập theo thứ tự hiển thị; `product_ids` để trống.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<CollectionFull>, Error> {
        let scope = principal.scope(&CATALOG_READ, Collection::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let find = read.find::<Collection>().filter(scope);
        let order = |row: &Collection| row.sort_order;
        let page = find.page_by(Collection::SORT_ORDER, order, Collection::ID, page).await?;
        let mut texts = texts_of(&read, page.data.iter().map(|row| row.id)).await?;
        let data = page.data.into_iter().map(|row| {
            let texts = texts.remove(&row.id).unwrap_or_default();
            CollectionFull::new(row, texts)
        });
        Ok(Page { data: data.collect::<Result<_, Error>>()?, pagination: page.pagination })
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<CollectionFull, Error> {
        let read = tenant.db().read();
        let found = load(&read, id).await?;
        scope::read(principal, &read, found.row.org_id, || not_found(id)).await?;
        Ok(found)
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = Some(format!("catalog.collection:{id}"));
        self.outbox
            .record(transaction, tenant, modules_common::caller::actor(principal), subject, event)
            .await
    }
}

/// Khoá dòng của bộ, kiểm quyền quản lý ở nút của nó, rồi phiên bản.
async fn lock_for_write(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<CollectionFull, Error> {
    transaction.find::<Collection>().filter(Collection::ID.eq(id)).for_update().one().await?;
    let found = load(transaction, id).await?;
    let org = found.row.org_id;
    scope::write(principal, transaction, &CATALOG_MANAGE, org, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != found.row.updated_at) {
        return Err(version::changed());
    }
    Ok(found)
}

/// Kiểm phần không cần database và đặt nó vào `full` (điều kiện, khung giờ, thứ tự); trả các dòng chữ mới.
fn check_changes(
    shop: &Shop,
    full: &mut CollectionFull,
    changes: &CollectionChanges,
) -> Result<Vec<CheckedText>, Error> {
    let mut problems = Vec::new();
    check_sort_order(changes.sort_order, &mut problems);
    if let Some(rules) = &changes.rules {
        full.rules = rules.clone().map(|given| given.check(shop.currency, &mut problems));
        full.row.rules = full.rules.as_ref().map(options::to_json).transpose()?;
    }
    if let Some(ids) = &changes.product_ids {
        check::ids("product_ids", ids, PRODUCTS_MAX, &mut problems);
        if full.rules.is_some() && !ids.is_empty() {
            problems.push(FieldError::new(
                "product_ids",
                "conflict",
                "cannot be combined with `rules`",
            ));
        }
    }
    let row = &mut full.row;
    row.visible = changes.visible.unwrap_or(row.visible);
    row.sort_order = changes.sort_order.unwrap_or(row.sort_order);
    row.starts_at = changes.starts_at.unwrap_or(row.starts_at);
    row.ends_at = changes.ends_at.unwrap_or(row.ends_at);
    if let (Some(from), Some(to)) = (row.starts_at, row.ends_at)
        && to <= from
    {
        problems.push(FieldError::new("ends_at", "range", "must be later than the start"));
    }
    let texts = check_texts(full, &changes.upsert, &mut problems);
    let removed = check_removed(
        &changes.remove_locales,
        full.texts.iter().map(|text| text.locale.as_str()),
        texts.iter().map(|text| text.row.locale.as_str()),
        &mut problems,
    );
    fail_if(problems)?;
    let known = |locale: &String| full.texts.iter().any(|old| old.locale == *locale);
    let mut locales = texts.iter().map(|text| &text.row.locale);
    if let Some(refused) = locales.find(|locale| !shop.allows(locale) && !known(locale)) {
        return Err(shop.not_allowed(refused));
    }
    full.texts.retain(|text| !removed.contains(&text.locale));
    // Chữ gửi lại y như cũ không phải là sửa.
    let same = |text: &CheckedText| text.asked.is_none() && full.texts.contains(&text.row);
    Ok(texts.into_iter().filter(|text| !same(text)).collect())
}

fn check_texts(
    full: &CollectionFull,
    inputs: &[TextInput],
    problems: &mut Vec<FieldError>,
) -> Vec<CheckedText> {
    let locales = check_locales(inputs.iter().map(|input| input.locale.as_str()), problems);
    let checked = inputs.iter().zip(locales).map(|(input, locale)| {
        let current = full.texts.iter().find(|text| text.locale == locale);
        let name = text::line("translations.name", &input.name, 1, NAME_MAX, problems);
        let given = input.slug.as_deref().or(current.map(|current| current.slug.as_str()));
        let slug = text::slug("translations.slug", given, &name, problems);
        let or_kept = |given: &Option<String>, kept: fn(&CollectionText) -> &String| {
            given.clone().or(current.map(kept).cloned()).unwrap_or_default()
        };
        let description = or_kept(&input.description, |text| &text.description);
        let field = "translations.description";
        let description = text::paragraphs(field, &description, DESCRIPTION_MAX, problems);
        let title = or_kept(&input.meta_title, |text| &text.meta_title);
        let title = meta::words("translations.meta_title", &title, meta::TITLE_MAX, problems);
        let summary = or_kept(&input.meta_description, |text| &text.meta_description);
        let field = "translations.meta_description";
        let summary = meta::words(field, &summary, meta::DESCRIPTION_MAX, problems);
        let row = CollectionText {
            id: current.map_or_else(Uuid::now_v7, |current| current.id),
            tenant_id: full.row.tenant_id,
            collection_id: full.row.id,
            locale,
            name,
            slug,
            description,
            meta_title: title,
            meta_description: summary,
            noindex: input.noindex.or(current.map(|text| text.noindex)).unwrap_or(false),
            ai_label: current.map_or(AiLabel::None.as_str(), |text| &text.ai_label).to_owned(),
        };
        CheckedText { row, asked: AiLabel::check(input.ai_label.as_deref(), problems) }
    });
    checked.collect()
}

/// Kiểm phần cần database (danh mục, thương hiệu, sản phẩm dùng được ở nút này) rồi ghi chữ và danh sách chọn tay.
async fn write_parts(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    full: &mut CollectionFull,
    before: Option<&CollectionFull>,
    changes: &CollectionChanges,
    checked: Vec<CheckedText>,
) -> Result<(), Error> {
    let (id, org) = (full.row.id, full.row.org_id);
    if let Some(rules) = full.rules.as_ref().filter(|_| changes.rules.is_some()) {
        let old = before.and_then(|before| before.rules.clone()).unwrap_or_default();
        rules::ensure_usable(transaction, tenant, org, &old, rules).await?;
    }
    if let Some(ids) = changes.product_ids.as_ref().filter(|ids| **ids != full.product_ids) {
        set_products(transaction, tenant, principal, full, ids).await?;
    }
    let mut texts = Vec::new();
    for CheckedText { mut row, asked } in checked {
        let old = full.texts.iter().find(|text| text.locale == row.locale);
        let writes = old != Some(&row);
        let before = AiLabel::stored(&row.ai_label);
        let label =
            ai_label::settled(transaction, principal, (id, org), before, asked, writes).await?;
        row.ai_label = label.as_str().to_owned();
        texts.push(row);
    }
    let kept = |text: &CollectionText| full.texts.iter().any(|now| now.locale == text.locale);
    let mut gone: Vec<String> = before
        .iter()
        .flat_map(|before| &before.texts)
        .filter(|text| !kept(text))
        .map(|text| text.locale.clone())
        .collect();
    gone.extend(texts.iter().map(|text| text.locale.clone()));
    if !gone.is_empty() && before.is_some() {
        let delete = transaction.delete::<CollectionText>();
        let delete = delete.filter(CollectionText::COLLECTION_ID.eq(id));
        delete.filter(CollectionText::LOCALE.is_in(gone.clone())).exec().await?;
    }
    // Thứ tự cố định: hai lệnh cùng slug ở hai ngôn ngữ không chờ vòng nhau trên index duy nhất.
    texts.sort_by(|a, b| a.locale.cmp(&b.locale));
    for text in &texts {
        transaction
            .insert(text.clone())
            .exec()
            .await
            .map_err(|error| if is_unique_violation(&error) { slug_taken(text) } else { error })?;
    }
    full.texts.retain(|text| !texts.iter().any(|new| new.locale == text.locale));
    full.texts.extend(texts);
    full.texts.sort_by(|a, b| a.locale.cmp(&b.locale));
    Ok(())
}

/// Thay danh sách chọn tay. Chỉ kiểm sản phẩm MỚI: danh sách đang có một mục không còn dùng được thì vẫn sắp lại được phần khác.
async fn set_products(
    transaction: &TenantTx,
    tenant: &TenantContext,
    principal: &Principal,
    full: &mut CollectionFull,
    ids: &[Uuid],
) -> Result<(), Error> {
    let known: BTreeSet<Uuid> = full.product_ids.iter().copied().collect();
    let fresh: BTreeSet<Uuid> = ids.iter().copied().filter(|id| !known.contains(id)).collect();
    let count = fresh.len();
    if related::usable(transaction, tenant, principal, full.row.org_id, fresh).await?.len() != count
    {
        return Err(Error::validation(vec![FieldError::new(
            "product_ids",
            "not_found",
            "lists a product that does not exist",
        )]));
    }
    let old = CollectionProduct::COLLECTION_ID.eq(full.row.id);
    transaction.delete::<CollectionProduct>().filter(old).exec().await?;
    let rows = ids.iter().rev().zip(0..).map(|(product_id, priority)| CollectionProduct {
        id: Uuid::now_v7(),
        tenant_id: full.row.tenant_id,
        collection_id: full.row.id,
        product_id: *product_id,
        priority,
    });
    let rows: Vec<CollectionProduct> = rows.collect();
    if !rows.is_empty() {
        transaction.insert_many(rows).exec().await?;
    }
    full.product_ids = ids.to_vec();
    Ok(())
}

pub(crate) async fn load<D: Queries + Sync>(db: &D, id: Uuid) -> Result<CollectionFull, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let found = db.find::<Collection>().filter(Collection::ID.eq(id)).one().await?;
    let row = found.ok_or_else(|| not_found(id))?;
    let texts = texts_of(db, [id]).await?.remove(&id).unwrap_or_default();
    let mut full = CollectionFull::new(row, texts)?;
    let find = db.find::<CollectionProduct>().filter(CollectionProduct::COLLECTION_ID.eq(id));
    let find = find.order_desc(CollectionProduct::PRIORITY);
    let ids = find.select((CollectionProduct::PRODUCT_ID,)).all().await?;
    full.product_ids = ids.into_iter().map(|(id,)| id).collect();
    Ok(full)
}

/// Chữ của các bộ `ids`, gom theo bộ, sắp theo ngôn ngữ. Một truy vấn.
pub(crate) async fn texts_of<D: Queries + Sync>(
    db: &D,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<HashMap<Uuid, Vec<CollectionText>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let ids: Vec<Uuid> = ids.into_iter().collect();
    let mut grouped: HashMap<Uuid, Vec<CollectionText>> = HashMap::new();
    if ids.is_empty() {
        return Ok(grouped);
    }
    let find = db.find::<CollectionText>().filter(CollectionText::COLLECTION_ID.is_in(ids));
    for row in find.order_asc(CollectionText::LOCALE).all().await? {
        grouped.entry(row.collection_id).or_default().push(row);
    }
    Ok(grouped)
}

/// Gỡ các sản phẩm `ids` bị xoá hẳn khỏi mọi bộ. Không đổi phiên bản của bộ, như xoá danh mục khỏi sản phẩm.
pub(crate) async fn erase_products(transaction: &TenantTx, ids: &[Uuid]) -> Result<(), Error> {
    let of_products = CollectionProduct::PRODUCT_ID.is_in(ids.to_vec());
    transaction.delete::<CollectionProduct>().filter(of_products).exec().await?;
    Ok(())
}

fn snapshot(full: &CollectionFull) -> CollectionSnapshot {
    let names = full.texts.iter().map(|text| NameSnapshot {
        locale: text.locale.clone(),
        name: text.name.clone(),
        slug: text.slug.clone(),
        ai_label: text.ai_label.clone(),
    });
    CollectionSnapshot {
        org_id: full.row.org_id,
        names: names.collect(),
        visible: full.row.visible,
        starts_at: full.row.starts_at,
        ends_at: full.row.ends_at,
        sort_order: full.row.sort_order,
        by_rules: full.rules.is_some(),
        product_count: full.product_ids.len(),
    }
}

fn slug_taken(text: &CollectionText) -> Error {
    Error::conflict(
        "catalog.collection_slug_taken",
        "Another collection already uses the slug `{slug}` in language `{locale}`.",
    )
    .with_param("slug", &text.slug)
    .with_param("locale", &text.locale)
}

pub(crate) fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.collection_not_found", "There is no collection `{id}`.")
        .with_param("id", id)
}
