//! Bảng phí giao cố định của cửa hàng, dùng khi chưa có module nào cắm `api::ShippingRates`: tên, phí, miễn phí từ một mức, tỉnh giao được.

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Queries as _, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use uuid::Uuid;

use crate::api::{DiscountLine, ShippingQuery, ShippingRate};
use crate::entity::ShippingMethod;
use crate::events::{ShippingMethodChanged, ShippingMethodSnapshot};
use crate::permissions::{ORDERS_MANAGE, ORDERS_READ};
use crate::service::{OrderService, UNIT, next_version};
use crate::text;
use crate::totals::{self, AMOUNT_MAX, Totals};

/// Số cách giao tối đa của một nút.
const METHODS_MAX: i64 = 100;
const PROVINCES_MAX: usize = 100;
const POSITION_MAX: i32 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodInput {
    pub name: String,
    pub pickup: bool,
    pub fee_minor: i64,
    pub free_from_minor: Option<i64>,
    pub province_codes: Vec<String>,
    pub active: bool,
    pub position: i32,
}

fn method_not_found() -> Error {
    Error::not_found("orders.shipping_method_not_found", "There is no such delivery method.")
}

fn check(input: MethodInput) -> Result<MethodInput, Error> {
    let mut problems = Vec::new();
    let name = text::line("name", &input.name, 1, text::NAME_MAX, &mut problems);
    text::range("fee_minor", input.fee_minor, 0, AMOUNT_MAX, &mut problems);
    if let Some(from) = input.free_from_minor {
        text::range("free_from_minor", from, 0, AMOUNT_MAX, &mut problems);
    }
    text::range("position", input.position.into(), 0, POSITION_MAX.into(), &mut problems);
    let mut provinces: Vec<String> =
        input.province_codes.iter().map(|code| code.trim().to_owned()).collect();
    provinces.sort_unstable();
    provinces.dedup();
    let plain = |code: &String| {
        (1..=9).contains(&code.len()) && code.chars().all(|c| c.is_ascii_alphanumeric())
    };
    if provinces.len() > PROVINCES_MAX || !provinces.iter().all(plain) {
        problems.push(
            FieldError::new(
                "province_codes",
                "invalid",
                "must be at most {max} codes of provinces, letters and digits",
            )
            .with_param("max", PROVINCES_MAX),
        );
    }
    text::finish(problems)?;
    Ok(MethodInput { name, province_codes: provinces, ..input })
}

/// Mã tỉnh của một cách giao; rỗng: mọi nơi.
pub(crate) fn provinces(row: &ShippingMethod) -> Vec<String> {
    row.province_codes.split(',').filter(|code| !code.is_empty()).map(str::to_owned).collect()
}

/// Tiền hàng tính vào mức miễn phí giao: sau khuyến mại; TRƯỚC khi trừ điểm (khoản ở vị trí `by_points`), vì điểm là cách trả chứ không làm đơn nhỏ đi; và giá riêng của hạng thì
/// tính lại theo giá mọi người trả. Nhờ vậy dùng thêm một điểm, hay lên một hạng, không bao giờ làm tổng phải trả tăng lên.
pub(crate) fn counted(
    currency: Currency,
    goods: &Totals,
    by_points: Option<usize>,
    lines: &[DiscountLine],
) -> Result<i64, Error> {
    let points = by_points.and_then(|at| goods.discounts.get(at)).copied();
    let mut counted = vec![goods.total_minor, points.unwrap_or_default()];
    for line in lines {
        let everyone = line.everyone_minor.unwrap_or(line.amount_minor);
        counted.push(totals::less(currency, everyone.max(line.amount_minor), line.amount_minor)?);
    }
    totals::add(currency, counted)
}

impl OrderService {
    /// Các cách giao cho `query`: của module đã cắm vào, không thì của bảng phí. Tỉnh chưa biết thì trả mọi cách, để website hiện trước.
    pub(crate) async fn rates(
        &self,
        tenant: &TenantContext,
        query: ShippingQuery<'_>,
    ) -> Result<Vec<ShippingRate>, Error> {
        if let Some(plug) = self.plugs.shipping_for(tenant).await?
            && plug.ready(tenant, query.org_id).await?
        {
            let mut rates = plug.rates(tenant, query).await?;
            rates.retain(|rate| (0..=AMOUNT_MAX).contains(&rate.fee_minor));
            // Tên chép vào đơn, cột có hạn: cắt ở đây để hai database cư xử như nhau.
            for rate in &mut rates {
                rate.name = rate.name.chars().take(text::NAME_MAX).collect();
            }
            return Ok(rates);
        }
        let read = tenant.db().read_latest();
        let chain = scope::chain(&read, tenant, query.org_id.as_uuid()).await?;
        let find = read.find::<ShippingMethod>().filter(ShippingMethod::ORG_ID.is_in(chain));
        let find = find
            .filter(ShippingMethod::ACTIVE.eq(true))
            .filter(ShippingMethod::CURRENCY.eq(query.currency.code().to_owned()));
        let find = find.order_asc(ShippingMethod::POSITION).order_asc(ShippingMethod::ID);
        let rows = find.all().await?;
        let there = |row: &ShippingMethod| {
            let served = provinces(row);
            row.pickup
                || served.is_empty()
                || query.province_code.is_none_or(|code| served.iter().any(|one| one == code))
        };
        let rates = rows.into_iter().filter(there).map(|row| {
            let free = row.free_from_minor.is_some_and(|from| query.goods_minor >= from);
            ShippingRate {
                code: row.id.to_string(),
                name: row.name,
                fee_minor: if free { 0 } else { row.fee_minor },
                pickup: row.pickup,
                days: None,
            }
        });
        Ok(rates.collect())
    }

    pub(crate) async fn list_methods(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<ShippingMethod>, Error> {
        let no_owner: Option<autoxide_kernel::db::Col<ShippingMethod, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<ShippingMethod>();
        let mut find =
            find.filter(principal.scope(&ORDERS_READ, ShippingMethod::ORG_ID, no_owner)?);
        if let Some(org) = org {
            find = find.filter(ShippingMethod::ORG_ID.eq(org));
        }
        find.page_by(ShippingMethod::POSITION, |row| row.position, ShippingMethod::ID, page).await
    }

    pub(crate) async fn get_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ShippingMethod, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<ShippingMethod>().filter(ShippingMethod::ID.eq(id));
        let row = find.one().await?.ok_or_else(method_not_found)?;
        scope::read(principal, &read, &ORDERS_READ, row.org_id, method_not_found).await?;
        Ok(row)
    }

    pub(crate) async fn create_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: MethodInput,
    ) -> Result<ShippingMethod, Error> {
        let input = check(input)?;
        let org = match org {
            Some(org) => org,
            None => {
                let read = tenant.db().read_latest();
                principal.default_unit(&read, &ORDERS_MANAGE).await?.as_uuid()
            }
        };
        let currency = self.catalog.currency(tenant).await?;
        let row = &row(tenant, org, currency, Uuid::now_v7(), input, Timestamp::now());
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &ORDERS_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            transaction.lock_key(&format!("orders.shipping:{org}")).await?;
            let own = transaction.find::<ShippingMethod>().filter(ShippingMethod::ORG_ID.eq(org));
            if own.count().await? >= METHODS_MAX {
                return Err(Error::conflict(
                    "orders.too_many_shipping_methods",
                    "A unit has at most {max} delivery methods.",
                )
                .with_param("max", METHODS_MAX));
            }
            transaction.insert(row.clone()).exec().await?;
            let change = Change::created(ShippingMethodSnapshot::of(row));
            self.method_event(&transaction, tenant, principal, row.id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(row.clone())
    }

    pub(crate) async fn update_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: MethodInput,
        expected: Option<Timestamp>,
    ) -> Result<ShippingMethod, Error> {
        let input = &check(input)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock(&transaction, principal, id, expected).await?;
            let after = ShippingMethod {
                name: input.name.clone(),
                pickup: input.pickup,
                fee_minor: input.fee_minor,
                free_from_minor: input.free_from_minor,
                province_codes: input.province_codes.join(","),
                active: input.active,
                position: input.position,
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<ShippingMethod>();
            let update = update
                .set(ShippingMethod::NAME, after.name.clone())
                .set(ShippingMethod::PICKUP, after.pickup)
                .set(ShippingMethod::FEE_MINOR, after.fee_minor)
                .set(ShippingMethod::FREE_FROM_MINOR, after.free_from_minor)
                .set(ShippingMethod::PROVINCE_CODES, after.province_codes.clone())
                .set(ShippingMethod::ACTIVE, after.active)
                .set(ShippingMethod::POSITION, after.position)
                .set(ShippingMethod::UPDATED_AT, after.updated_at);
            update.filter(ShippingMethod::ID.eq(id)).exec().await?;
            let snapshots =
                (ShippingMethodSnapshot::of(&before), ShippingMethodSnapshot::of(&after));
            let change = Change::updated(snapshots.0, snapshots.1);
            self.method_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đơn đã chép tên và phí, nên xoá không ảnh hưởng đơn nào.
    pub(crate) async fn delete_method(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock(&transaction, principal, id, expected).await?;
            let delete = transaction.delete::<ShippingMethod>();
            delete.filter(ShippingMethod::ID.eq(id)).exec().await?;
            let change = Change::deleted(ShippingMethodSnapshot::of(&before));
            self.method_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn method_event(
        &self,
        transaction: &autoxide_kernel::db::TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change<ShippingMethodSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("orders.shipping_method:{id}"));
        let event = ShippingMethodChanged(change);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

async fn lock(
    transaction: &autoxide_kernel::db::TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<ShippingMethod, Error> {
    let find = transaction.find::<ShippingMethod>().filter(ShippingMethod::ID.eq(id));
    let row = find.for_update().one().await?.ok_or_else(method_not_found)?;
    let hidden = method_not_found;
    UNIT.require_write_at(principal, transaction, &ORDERS_MANAGE, row.org_id, hidden).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

fn row(
    tenant: &TenantContext,
    org_id: Uuid,
    currency: Currency,
    id: Uuid,
    input: MethodInput,
    now: Timestamp,
) -> ShippingMethod {
    ShippingMethod {
        id,
        tenant_id: TenantKey::new(tenant.id()),
        org_id,
        name: input.name,
        pickup: input.pickup,
        fee_minor: input.fee_minor,
        currency: currency.code().to_owned(),
        free_from_minor: input.free_from_minor,
        province_codes: input.province_codes.join(","),
        active: input.active,
        position: input.position,
        updated_at: now,
    }
}
