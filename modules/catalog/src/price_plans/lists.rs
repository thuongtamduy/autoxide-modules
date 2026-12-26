//! Bảng giá theo nhóm khách: tạo, sửa, xoá; và các danh sách đọc của giá nâng cao. Ai được dùng bảng nào là việc của module khách hàng.
//!
//! Tạo, đổi, bật / tắt bảng giá đổi số tiền người mua trả, nên cần `catalog.prices.write` ở nút của bảng.

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use autoxide_kernel::version;
use uuid::Uuid;

use super::changes::PriceService;
use super::entity::{CANCELLED, PriceHistory, PriceList, PricePlan};
use super::events::{PriceListCreated, PriceListDeleted, PriceListSnapshot, PriceListUpdated};
use super::priority::Decision;
use super::resolve::{Listed, Place, not_over, prices_at};
use crate::categories::{NAME_MAX, fail_if};
use crate::entity::{Price, Product, Variant};
use crate::permissions::{CATALOG_PRICES_WRITE, CATALOG_READ};
use crate::products;
use crate::taxes::{self, Tax};
use crate::{prices, scope, text};

/// Tình trạng của một giá đặt riêng lúc hỏi.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlanState {
    Scheduled,
    Active,
    Ended,
    Cancelled,
}

impl PlanState {
    /// Theo giờ, không theo sổ đã ghi tới đâu.
    pub(crate) fn of(plan: &PricePlan, now: Timestamp) -> Self {
        if plan.state == CANCELLED {
            PlanState::Cancelled
        } else if plan.ends_at.is_some_and(|end| end <= now) {
            PlanState::Ended
        } else if plan.starts_at > now {
            PlanState::Scheduled
        } else {
            PlanState::Active
        }
    }

    fn filter(self, now: Timestamp) -> Cond<PricePlan> {
        let kept = Cond::all().with(PricePlan::STATE.ne(CANCELLED.to_owned()));
        match self {
            PlanState::Cancelled => PricePlan::STATE.eq(CANCELLED.to_owned()),
            PlanState::Ended => kept.with(PricePlan::ENDS_AT.lte(Some(now))),
            PlanState::Scheduled => kept.with(PricePlan::STARTS_AT.gt(now)).with(not_over(now)),
            PlanState::Active => kept.with(PricePlan::STARTS_AT.lte(now)).with(not_over(now)),
        }
    }
}

/// Lọc danh sách giá đặt riêng, và sổ lịch sử (trừ `state`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PriceFilter {
    pub org_id: Option<Uuid>,
    pub product_id: Option<Uuid>,
    pub variant_id: Option<Uuid>,
    pub price_list_id: Option<Uuid>,
    pub state: Option<PlanState>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct PriceListChanges {
    pub name: Option<String>,
    pub active: Option<bool>,
}

/// Giá của một biến thể tại một nút.
#[derive(Debug, Clone)]
pub(crate) struct UnitPrice {
    pub variant: Variant,
    pub charged: Decision,
}

/// Giá của một sản phẩm tại một nút, và thuế đã dùng để so.
#[derive(Debug, Clone)]
pub(crate) struct UnitPrices {
    pub currency: Currency,
    pub tax_category: Option<String>,
    pub tax: Option<Tax>,
    /// Ngày (ở Việt Nam) của mức thuế đó.
    pub tax_on: Date,
    pub variants: Vec<UnitPrice>,
}

impl PriceService {
    pub(crate) async fn plans(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: PriceFilter,
        page: &PageRequest,
    ) -> Result<Page<PricePlan>, Error> {
        const NO_OWNER: Option<Col<PricePlan, Uuid>> = None;
        let scope = principal.scope(&CATALOG_READ, PricePlan::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<PricePlan>().filter(scope);
        for (column, value) in [
            (PricePlan::ORG_ID, filter.org_id),
            (PricePlan::PRODUCT_ID, filter.product_id),
            (PricePlan::VARIANT_ID, filter.variant_id),
        ] {
            if let Some(value) = value {
                find = find.filter(column.eq(value));
            }
        }
        if let Some(list) = filter.price_list_id {
            find = find.filter(PricePlan::PRICE_LIST_ID.eq(Some(list)));
        }
        if let Some(state) = filter.state {
            find = find.filter(state.filter(Timestamp::now()));
        }
        find.page(PricePlan::ID, page).await
    }

    /// Sổ lịch sử giá, theo thứ tự ghi.
    pub(crate) async fn history(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: PriceFilter,
        page: &PageRequest,
    ) -> Result<Page<PriceHistory>, Error> {
        const NO_OWNER: Option<Col<PriceHistory, Uuid>> = None;
        let scope = principal.scope(&CATALOG_READ, PriceHistory::ORG_ID, NO_OWNER)?;
        let read = tenant.db().read();
        let mut find = read.find::<PriceHistory>().filter(scope);
        for (column, value) in [
            (PriceHistory::ORG_ID, filter.org_id),
            (PriceHistory::PRODUCT_ID, filter.product_id),
            (PriceHistory::VARIANT_ID, filter.variant_id),
        ] {
            if let Some(value) = value {
                find = find.filter(column.eq(value));
            }
        }
        if let Some(list) = filter.price_list_id {
            find = find.filter(PriceHistory::PRICE_LIST_ID.eq(Some(list)));
        }
        find.page(PriceHistory::ID, page).await
    }

    /// Giá người mua trả tại nút `org` cho các biến thể của một sản phẩm, lúc này. Cần `catalog.read` ở nút đó; sản phẩm của nút trên cũng
    /// xem được giá, vì nút đó bán nó.
    pub(crate) async fn unit_prices(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_id: Uuid,
        org: Uuid,
        price_list: Option<Uuid>,
        currency: Option<&str>,
    ) -> Result<UnitPrices, Error> {
        let mut problems = Vec::new();
        let selling = self.shops.of(tenant).await?.currency;
        let currency = prices::currency(currency, selling, &mut problems);
        fail_if(problems)?;
        let read = tenant.db().read_latest();
        principal.require_at(&read, &CATALOG_READ, scope::target(org)).await?;
        let chain = scope::chain(&read, tenant, org).await?;
        let find = read.find::<Product>().filter(Product::ID.eq(product_id));
        let product = find.filter(Product::ORG_ID.is_in(chain.iter().copied())).one().await?;
        let hidden = || products::not_found(product_id);
        let product = product.ok_or_else(hidden)?;
        // Hàng của nút trên thì chỉ sau khi người mua đã thấy nó: hàng nháp mà người gọi không đọc được thì như không có.
        if product.first_active_at.is_none() {
            scope::read(principal, &read, product.org_id, hidden).await?;
        }
        let find = read.find::<Variant>().filter(Variant::PRODUCT_ID.eq(product_id));
        let variants = find.order_asc(Variant::ID).all().await?;
        let of = Price::VARIANT_ID.is_in(variants.iter().map(|variant| variant.id));
        let rows = read.find::<Price>().filter(of).all().await?;
        let tax_category = product.tax_category.as_deref();
        let listed = rows.iter();
        let listed =
            listed.map(|price| Listed { product_org: product.org_id, tax_category, price });
        let listed: Vec<Listed<'_>> = listed.collect();
        let (place, now) = (Place::Unit(chain), Timestamp::now());
        let prices = prices_at(&read, &place, currency, price_list, &listed, now).await?;
        let found = variants.into_iter().filter_map(|variant| {
            let charged = prices.of(variant.id)?.clone();
            Some(UnitPrice { variant, charged })
        });
        Ok(UnitPrices {
            variants: found.collect(),
            currency,
            tax: Tax::on(currency, tax_category, now),
            tax_on: taxes::day_of(now)?,
            tax_category: product.tax_category.clone(),
        })
    }

    pub(crate) async fn lists(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        page: &PageRequest,
    ) -> Result<Page<PriceList>, Error> {
        const NO_OWNER: Option<Col<PriceList, Uuid>> = None;
        let scope = principal.scope(&CATALOG_READ, PriceList::ORG_ID, NO_OWNER)?;
        tenant.db().read().find::<PriceList>().filter(scope).page(PriceList::ID, page).await
    }

    pub(crate) async fn create_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        name: &str,
    ) -> Result<PriceList, Error> {
        let mut problems = Vec::new();
        let name = text::line("name", name, 1, NAME_MAX, &mut problems);
        fail_if(problems)?;
        let transaction = tenant.db().begin_write().await?;
        let org = match org {
            Some(org) => org,
            None => principal.default_unit(&transaction, &CATALOG_PRICES_WRITE).await?.as_uuid(),
        };
        let now = Timestamp::now();
        let list = PriceList {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name,
            active: true,
            created_at: now,
            updated_at: now,
        };
        let at = scope::target(org);
        principal.require_write_at(&transaction, &CATALOG_PRICES_WRITE, at).await?;
        transaction.insert(list.clone()).exec().await?;
        let event = PriceListCreated(Change::created(snapshot(&list)));
        self.record(&transaction, tenant, principal, list.id, &event).await?;
        transaction.commit().await?;
        Ok(list)
    }

    pub(crate) async fn update_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        changes: PriceListChanges,
        expected: Option<Timestamp>,
    ) -> Result<PriceList, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock(&transaction, principal, id, expected).await?;
        let mut problems = Vec::new();
        let name = match &changes.name {
            Some(name) => text::line("name", name, 1, NAME_MAX, &mut problems),
            None => before.name.clone(),
        };
        fail_if(problems)?;
        let update = transaction
            .update::<PriceList>()
            .set(PriceList::NAME, name)
            .set(PriceList::ACTIVE, changes.active.unwrap_or(before.active))
            .set(PriceList::UPDATED_AT, Timestamp::now())
            .filter(PriceList::ID.eq(id));
        let after = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        let event = PriceListUpdated(Change::updated(snapshot(&before), snapshot(&after)));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá bảng giá chưa từng có giá nào; đã có thì tắt nó.
    pub(crate) async fn delete_list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng bảng giá bị khoá: lệnh đặt giá cho nó (khoá chia sẻ) phải chờ.
        let before = lock(&transaction, principal, id, expected).await?;
        let used = PricePlan::PRICE_LIST_ID.eq(Some(id));
        if transaction.find::<PricePlan>().filter(used).exists().await? {
            return Err(Error::conflict(
                "catalog.price_list_in_use",
                "The price list has had prices, which stay on record; turn it off instead.",
            ));
        }
        transaction.delete::<PriceList>().filter(PriceList::ID.eq(id)).exec().await?;
        let event = PriceListDeleted(Change::deleted(snapshot(&before)));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = Some(format!("catalog.price_list:{id}"));
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, event).await
    }
}

/// Khoá dòng bảng giá, kiểm quyền ở nút của nó, rồi phiên bản.
async fn lock(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<PriceList, Error> {
    let find = transaction.find::<PriceList>().filter(PriceList::ID.eq(id)).for_update();
    let list = find.one().await?.ok_or_else(|| not_found(id))?;
    let org = list.org_id;
    scope::write(principal, transaction, &CATALOG_PRICES_WRITE, org, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != list.updated_at) {
        return Err(version::changed());
    }
    Ok(list)
}

fn snapshot(list: &PriceList) -> PriceListSnapshot {
    PriceListSnapshot { org_id: list.org_id, name: list.name.clone(), active: list.active }
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.price_list_not_found", "There is no price list `{id}`.")
        .with_param("id", id)
}
