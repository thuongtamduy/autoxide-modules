//! Kho: thêm, sửa, tắt, xoá, và nơi bán nào lấy được hàng của kho nào ([`usable`]).

use std::collections::BTreeMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Executor, Handle, InTenant, Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{
    Count, Lot, Stock, Transfer, Warehouse, count_status, serves, transfer_status,
};
use crate::errors::{refuse, text, warehouse_not_found};
use crate::events::{WarehouseChanged, WarehouseSnapshot};
use crate::permissions::{INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::service::{InventoryService, UNIT, next_version, unchanged};

const CODE_MAX: usize = 32;
const NAME_MAX: usize = 200;
const ADDRESS_MAX: usize = 500;
const PRIORITY_MAX: i32 = 10_000;
/// Số kho nhiều nhất của một khách: chọn kho cho một đơn xét mọi kho phục vụ nơi bán.
pub(crate) const WAREHOUSES_MAX: i64 = 500;

/// Phần người ta khai của một kho, chưa kiểm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WarehouseInput {
    pub code: String,
    pub name: String,
    pub address: Option<String>,
    pub active: bool,
    pub priority: i32,
    pub serves: String,
    pub allow_backorder: bool,
}

fn check(input: WarehouseInput) -> Result<WarehouseInput, Error> {
    let mut problems = Vec::new();
    let code = input.code.trim().to_uppercase();
    let allowed = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || matches!(c, '-' | '_');
    if code.is_empty() || code.len() > CODE_MAX || !code.chars().all(allowed) {
        problems.push(
            FieldError::new(
                "code",
                "characters",
                "must be 1 to {max} letters without accents, digits, `-` or `_`",
            )
            .with_param("max", CODE_MAX),
        );
    }
    let name = text("name", Some(input.name), NAME_MAX, &mut problems).unwrap_or_default();
    if name.is_empty() {
        problems.push(FieldError::new("name", "required", "must not be empty"));
    }
    let address = text("address", input.address, ADDRESS_MAX, &mut problems);
    if !(0..=PRIORITY_MAX).contains(&input.priority) {
        problems.push(
            FieldError::new("priority", "range", "must be between 0 and {max}")
                .with_param("max", PRIORITY_MAX),
        );
    }
    if !serves::ALL.contains(&input.serves.as_str()) {
        problems.push(FieldError::new(
            "serves",
            "choice",
            "must be `own_unit`, `units_below` or `everyone`",
        ));
    }
    refuse(problems)?;
    Ok(WarehouseInput { code, name, address, ..input })
}

fn code_taken(code: &str) -> Error {
    Error::conflict(
        "inventory.warehouse_code_taken",
        "The code `{code}` belongs to another warehouse.",
    )
    .with_param("code", code)
}

/// Kho mà nơi bán ở nút `org` lấy được hàng, theo thứ tự ưu tiên: kho đang bật của chính nó, của nút trên có phục vụ xuống, và kho phục vụ mọi
/// nơi. Bỏ kho của nút đang khoá. Một câu cho cây, một câu cho kho, và một câu cho mỗi nút có kho.
pub(crate) async fn usable<D>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<Vec<Warehouse>, Error>
where
    D: Executor + Handle<Access = InTenant> + Queries,
{
    let chain = scope::chain(db, tenant, org).await?;
    usable_from(db, tenant, org, &chain).await
}

/// Kho `house` có phục vụ nút `org` không; `chain`: nút đó và các nút trên nó. Cùng luật với câu truy vấn ở [`usable_from`].
fn serves_unit(house: &Warehouse, org: Uuid, chain: &[Uuid]) -> bool {
    house.org_id == org
        || house.serves == serves::EVERYONE
        || (house.serves == serves::UNITS_BELOW && chain.contains(&house.org_id))
}

async fn usable_from<D>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
    chain: &[Uuid],
) -> Result<Vec<Warehouse>, Error>
where
    D: Executor + Handle<Access = InTenant> + Queries,
{
    let below = Cond::all()
        .with(Warehouse::SERVES.eq(serves::UNITS_BELOW.to_owned()))
        .with(Warehouse::ORG_ID.is_in(chain.iter().copied()));
    let from = Cond::any()
        .with(Warehouse::ORG_ID.eq(org))
        .with(below)
        .with(Warehouse::SERVES.eq(serves::EVERYONE.to_owned()));
    let find = db.find::<Warehouse>().filter(Warehouse::ACTIVE.eq(true)).filter(from);
    let mut houses = find.order_asc(Warehouse::PRIORITY).order_asc(Warehouse::ID).all().await?;
    let mut open: BTreeMap<Uuid, bool> = BTreeMap::new();
    for house in &houses {
        if open.contains_key(&house.org_id) {
            continue;
        }
        let unit = OrgId::from_uuid(house.org_id);
        let writable = match OrgTree::ensure_writable_unlocked(db, tenant.id(), unit).await {
            Ok(()) => true,
            Err(error) if error.code() == "org_frozen" => false,
            Err(error) => return Err(error),
        };
        open.insert(house.org_id, writable);
    }
    houses.retain(|house| open.get(&house.org_id) == Some(&true));
    Ok(houses)
}

/// Như [`usable`], trong transaction ghi: giữ khoá chia sẻ các kho đó, bỏ kho vừa bị tắt, bị xoá hay thôi phục vụ nút này.
pub(crate) async fn usable_locked(
    transaction: &TenantTx,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<Vec<Warehouse>, Error> {
    let chain = scope::chain(transaction, tenant, org).await?;
    let houses = usable_from(transaction, tenant, org, &chain).await?;
    let find = transaction.find::<Warehouse>();
    let find = find.filter(Warehouse::ID.is_in(houses.iter().map(|house| house.id)));
    let mut houses = find.order_asc(Warehouse::ID).for_share().all().await?;
    houses.retain(|house| house.active && serves_unit(house, org, &chain));
    houses.sort_by_key(|house| (house.priority, house.id));
    Ok(houses)
}

impl InventoryService {
    pub(crate) async fn list_warehouses(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        active: Option<bool>,
        page: &PageRequest,
    ) -> Result<Page<Warehouse>, Error> {
        let no_owner: Option<Col<Warehouse, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Warehouse::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        let mut find = read.find::<Warehouse>().filter(allowed);
        if let Some(active) = active {
            find = find.filter(Warehouse::ACTIVE.eq(active));
        }
        find.page_by(Warehouse::PRIORITY, |row| row.priority, Warehouse::ID, page).await
    }

    /// Kho mà hàng của kho `from` gửi tới được: kho người gọi đọc được, và kho ở nút trên của kho đi (cửa hàng trả hàng về kho tổng).
    pub(crate) async fn list_transfer_destinations(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        from: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Warehouse>, Error> {
        let house = self.house_to_read(tenant, principal, from).await?;
        let read = tenant.db().read();
        principal.require_at(&read, &INVENTORY_WRITE, scope::target(house.org_id)).await?;
        let no_owner: Option<Col<Warehouse, Uuid>> = None;
        let above = scope::chain(&read, tenant, house.org_id).await?;
        let reachable = Cond::any()
            .with(principal.scope(&INVENTORY_READ, Warehouse::ORG_ID, no_owner)?)
            .with(Warehouse::ORG_ID.is_in(above));
        let find = read.find::<Warehouse>().filter(reachable).filter(Warehouse::ID.ne(from));
        let find = find.filter(Warehouse::ACTIVE.eq(true));
        find.page_by(Warehouse::PRIORITY, |row| row.priority, Warehouse::ID, page).await
    }

    pub(crate) async fn create_warehouse(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Option<Uuid>,
        input: WarehouseInput,
    ) -> Result<Warehouse, Error> {
        let input = check(input)?;
        let org_id = match org_id {
            Some(org_id) => org_id,
            None => {
                let read = tenant.db().read_latest();
                principal.default_unit(&read, &INVENTORY_MANAGE).await?.as_uuid()
            }
        };
        let now = Timestamp::now();
        let row = Warehouse {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id,
            search_text: word_key(&format!("{} {}", input.code, input.name)),
            code: input.code,
            name: input.name,
            address: input.address,
            active: input.active,
            priority: input.priority,
            serves: input.serves,
            allow_backorder: input.allow_backorder,
            created_at: now,
            updated_at: now,
        };
        let transaction = tenant.db().begin_write().await?;
        principal.require_write_at(&transaction, &INVENTORY_MANAGE, scope::target(org_id)).await?;
        if transaction.find::<Warehouse>().count().await? >= WAREHOUSES_MAX {
            return Err(Error::conflict(
                "inventory.warehouses_full",
                "There can be at most {max} warehouses.",
            )
            .with_param("max", WAREHOUSES_MAX));
        }
        let target = [Warehouse::TENANT_ID.key(), Warehouse::CODE.key()];
        if transaction.insert(row.clone()).on_conflict_do_nothing(target).exec().await? == 0 {
            return Err(code_taken(&row.code));
        }
        let change = WarehouseChanged(Change::created(WarehouseSnapshot::of(&row)));
        self.house_event(&transaction, tenant, principal, row.id, &change).await?;
        transaction.commit().await?;
        Ok(row)
    }

    /// Thay mọi phần sửa được. Nút của kho không đổi được: sổ của nó thuộc nút đó.
    pub(crate) async fn update_warehouse(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: WarehouseInput,
        expected: Option<Timestamp>,
    ) -> Result<Warehouse, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = self.house_to_change(&transaction, principal, id, expected).await?;
        let input = check(input)?;
        let after = Warehouse {
            search_text: word_key(&format!("{} {}", input.code, input.name)),
            code: input.code,
            name: input.name,
            address: input.address,
            active: input.active,
            priority: input.priority,
            serves: input.serves,
            allow_backorder: input.allow_backorder,
            ..before.clone()
        };
        if after == before {
            transaction.rollback().await?;
            return Ok(before);
        }
        let after = Warehouse { updated_at: next_version(before.updated_at), ..after };
        let same_code = transaction.find::<Warehouse>();
        let same_code = same_code.filter(Warehouse::CODE.eq(after.code.clone()));
        if same_code.filter(Warehouse::ID.ne(id)).exists().await? {
            return Err(code_taken(&after.code));
        }
        let update = transaction
            .update::<Warehouse>()
            .set(Warehouse::CODE, after.code.clone())
            .set(Warehouse::NAME, after.name.clone())
            .set(Warehouse::ADDRESS, after.address.clone())
            .set(Warehouse::ACTIVE, after.active)
            .set(Warehouse::PRIORITY, after.priority)
            .set(Warehouse::SERVES, after.serves.clone())
            .set(Warehouse::ALLOW_BACKORDER, after.allow_backorder)
            .set(Warehouse::SEARCH_TEXT, after.search_text.clone())
            .set(Warehouse::UPDATED_AT, after.updated_at);
        let updated = update.filter(Warehouse::ID.eq(id)).exec().await;
        // Hai người cùng đổi hai kho sang một mã: câu đọc trên không thấy nhau, chỉ mục duy nhất thì có.
        updated.map_err(|error| {
            if autoxide_kernel::db::is_unique_violation(&error) {
                code_taken(&after.code)
            } else {
                error
            }
        })?;
        let (was, is) = (WarehouseSnapshot::of(&before), WarehouseSnapshot::of(&after));
        let change = WarehouseChanged(Change::updated(was, is));
        self.house_event(&transaction, tenant, principal, id, &change).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá kho chưa từng có dòng sổ nào. Đã có thì tắt đi: sổ phải còn.
    pub(crate) async fn delete_warehouse(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = self.house_to_change(&transaction, principal, id, expected).await?;
        let used = transaction.find::<Stock>().filter(Stock::WAREHOUSE_ID.eq(id));
        let used = used.filter(Stock::SEQUENCE.gt(0)).exists().await?;
        let coming = transaction.find::<Transfer>().filter(Transfer::TO_WAREHOUSE_ID.eq(id));
        let coming = coming.filter(Transfer::STATUS.eq(transfer_status::IN_TRANSIT.to_owned()));
        let counted = transaction.find::<Count>().filter(Count::WAREHOUSE_ID.eq(id));
        let counted = counted.filter(Count::STATUS.eq(count_status::OPEN.to_owned()));
        if used || coming.exists().await? || counted.exists().await? {
            return Err(Error::conflict(
                "inventory.warehouse_in_use",
                "This warehouse has a stock ledger, goods on their way to it or an open count, so it cannot be deleted. Turn it off instead.",
            ));
        }
        transaction.delete::<Lot>().filter(Lot::WAREHOUSE_ID.eq(id)).exec().await?;
        transaction.delete::<Stock>().filter(Stock::WAREHOUSE_ID.eq(id)).exec().await?;
        transaction.delete::<Warehouse>().filter(Warehouse::ID.eq(id)).exec().await?;
        let change = WarehouseChanged(Change::deleted(WarehouseSnapshot::of(&before)));
        self.house_event(&transaction, tenant, principal, id, &change).await?;
        transaction.commit().await
    }

    /// Kho `id` để sửa: khoá riêng nó, nên mọi lệnh đang ghi hàng vào nó xong trước đã.
    async fn house_to_change(
        &self,
        transaction: &TenantTx,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<Warehouse, Error> {
        let find = transaction.find::<Warehouse>().filter(Warehouse::ID.eq(id));
        let house = find.for_update().one().await?.ok_or_else(|| warehouse_not_found(id))?;
        let hidden = || warehouse_not_found(id);
        UNIT.require_write_at(principal, transaction, &INVENTORY_MANAGE, house.org_id, hidden)
            .await?;
        unchanged(expected, house.updated_at)?;
        Ok(house)
    }

    async fn house_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: &WarehouseChanged,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.warehouse:{id}"));
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, change).await
    }
}
