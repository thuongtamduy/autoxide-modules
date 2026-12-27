//! Nhà cung cấp: mua hàng của ai. Thuộc một nút; kho của nút đó và các nút dưới mua được.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Executor, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::search::word_key;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::Supplier;
use crate::errors::{refuse, supplier_not_found, text};
use crate::events::{SupplierChanged, SupplierSnapshot};
use crate::movements::NOTE_MAX;
use crate::permissions::{INVENTORY_PURCHASE, INVENTORY_READ};
use crate::service::{InventoryService, UNIT, next_version, unchanged};

const CODE_MAX: usize = 32;
const NAME_MAX: usize = 200;
const LEAD_DAYS_MAX: i32 = 365;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SupplierInput {
    pub code: String,
    pub name: String,
    pub tax_code: Option<String>,
    pub lead_days: Option<i32>,
    pub note: Option<String>,
    pub active: bool,
}

pub(crate) fn check(input: SupplierInput) -> Result<SupplierInput, Error> {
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
    let tax_code = input.tax_code.map(|raw| raw.trim().to_owned()).filter(|raw| !raw.is_empty());
    // Mã số thuế 10 số, đơn vị phụ thuộc thêm `-` và 3 số, hộ và cá nhân 12 số; nhà cung cấp nước ngoài thì chữ và số của nước họ.
    let digits = |c: char| c.is_ascii_alphanumeric() || c == '-';
    if tax_code.as_ref().is_some_and(|code| code.len() > 20 || !code.chars().all(digits)) {
        problems.push(FieldError::new(
            "tax_code",
            "characters",
            "must be at most 20 letters, digits or `-`",
        ));
    }
    if input.lead_days.is_some_and(|days| !(0..=LEAD_DAYS_MAX).contains(&days)) {
        problems.push(
            FieldError::new("lead_days", "range", "must be between 0 and {max}")
                .with_param("max", LEAD_DAYS_MAX),
        );
    }
    let note = text("note", input.note, NOTE_MAX, &mut problems);
    refuse(problems)?;
    Ok(SupplierInput { code, name, tax_code, note, ..input })
}

impl InventoryService {
    pub(crate) async fn list_suppliers(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        active: Option<bool>,
        warehouse_id: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Supplier>, Error> {
        let no_owner: Option<Col<Supplier, Uuid>> = None;
        let mut allowed = principal.scope(&INVENTORY_READ, Supplier::ORG_ID, no_owner)?;
        let read = tenant.db().read();
        if let Some(id) = warehouse_id {
            // Kho này mua được của ai: cả nhà cung cấp ở nút trên, mà người của cửa hàng không thấy ở danh sách thường.
            let house = self.house_to_read(tenant, principal, id).await?;
            let at = scope::target(house.org_id);
            principal.require_at(&read, &INVENTORY_PURCHASE, at).await?;
            allowed = Supplier::ORG_ID.is_in(scope::chain(&read, tenant, house.org_id).await?);
        }
        let mut find = read.find::<Supplier>().filter(allowed);
        if let Some(active) = active {
            find = find.filter(Supplier::ACTIVE.eq(active));
        }
        find.page_by(Supplier::CODE, |row| row.code.clone(), Supplier::ID, page).await
    }

    pub(crate) async fn get_supplier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Supplier, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Supplier>().filter(Supplier::ID.eq(id));
        let row = find.one().await?.ok_or_else(|| supplier_not_found(id))?;
        let hidden = || supplier_not_found(id);
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hidden).await?;
        Ok(row)
    }

    pub(crate) async fn create_supplier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Option<Uuid>,
        input: SupplierInput,
    ) -> Result<Supplier, Error> {
        let input = check(input)?;
        let org_id = match org_id {
            Some(org_id) => org_id,
            None => {
                let read = tenant.db().read_latest();
                principal.default_unit(&read, &INVENTORY_PURCHASE).await?.as_uuid()
            }
        };
        let input = &input;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let made = self.add_supplier(&transaction, tenant, principal, org_id, input).await?;
            transaction.commit().await?;
            Ok(made)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Phần ghi của [`create_supplier`](Self::create_supplier), cho cả file nhập. `input` đã kiểm.
    pub(crate) async fn add_supplier(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        org_id: Uuid,
        input: &SupplierInput,
    ) -> Result<Supplier, Error> {
        let at = scope::target(org_id);
        principal.require_write_at(transaction, &INVENTORY_PURCHASE, at).await?;
        let now = Timestamp::now();
        let row = supplier(tenant, org_id, input.clone(), now);
        code_is_free(transaction, &row).await?;
        transaction.insert(row.clone()).exec().await?;
        let change = Change::created(SupplierSnapshot::of(&row));
        self.supplier_event(transaction, tenant, principal, row.id, change).await?;
        Ok(row)
    }

    /// Thay mọi phần sửa được.
    pub(crate) async fn update_supplier(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: SupplierInput,
        expected: Option<Timestamp>,
    ) -> Result<Supplier, Error> {
        let input = &check(input)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Supplier>().filter(Supplier::ID.eq(id));
            let before = find.for_update().one().await?.ok_or_else(|| supplier_not_found(id))?;
            let hidden = || supplier_not_found(id);
            let permission = &INVENTORY_PURCHASE;
            UNIT.require_write_at(principal, &transaction, permission, before.org_id, hidden)
                .await?;
            unchanged(expected, before.updated_at)?;
            let after = Supplier {
                id,
                created_at: before.created_at,
                ..supplier(tenant, before.org_id, input.clone(), next_version(before.updated_at))
            };
            if after.code != before.code {
                code_is_free(&transaction, &after).await?;
            }
            let update = transaction
                .update::<Supplier>()
                .set(Supplier::CODE, after.code.clone())
                .set(Supplier::NAME, after.name.clone())
                .set(Supplier::TAX_CODE, after.tax_code.clone())
                .set(Supplier::LEAD_DAYS, after.lead_days)
                .set(Supplier::NOTE, after.note.clone())
                .set(Supplier::ACTIVE, after.active)
                .set(Supplier::SEARCH_TEXT, after.search_text.clone())
                .set(Supplier::UPDATED_AT, after.updated_at);
            update.filter(Supplier::ID.eq(id)).exec().await?;
            let (was, is) = (SupplierSnapshot::of(&before), SupplierSnapshot::of(&after));
            let change = Change::updated(was, is);
            self.supplier_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    async fn supplier_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change<SupplierSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("inventory.supplier:{id}"));
        let actor = Actor::from(principal);
        self.outbox.record(transaction, tenant, actor, subject, &SupplierChanged(change)).await
    }
}

fn supplier(
    tenant: &TenantContext,
    org_id: Uuid,
    input: SupplierInput,
    now: Timestamp,
) -> Supplier {
    Supplier {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id,
        search_text: word_key(&format!("{} {}", input.code, input.name)),
        code: input.code,
        name: input.name,
        tax_code: input.tax_code,
        lead_days: input.lead_days,
        note: input.note,
        active: input.active,
        created_at: now,
        updated_at: now,
    }
}

/// Mã chưa ai dùng trong khách. Khoá bằng tên thay vì chỉ mục duy nhất: xem `Supplier::code`.
async fn code_is_free(transaction: &TenantTx, row: &Supplier) -> Result<(), Error> {
    transaction.lock_key("inventory.supplier_codes").await?;
    let find = transaction.find::<Supplier>().filter(Supplier::CODE.eq(row.code.clone()));
    if find.filter(Supplier::ID.ne(row.id)).exists().await? {
        return Err(Error::conflict(
            "inventory.supplier_code_taken",
            "The code `{code}` belongs to another supplier.",
        )
        .with_param("code", &row.code));
    }
    Ok(())
}

/// Nhà cung cấp `id` mà kho ở nút `org` mua được: của nút đó hay nút trên, và còn dùng.
pub(crate) async fn usable_supplier<D: Executor + autoxide_kernel::db::Queries>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
    id: Uuid,
) -> Result<Supplier, Error>
where
    autoxide_kernel::db::Tenant: autoxide_kernel::db::AcceptedBy<D::Access>,
{
    let row = db.find::<Supplier>().filter(Supplier::ID.eq(id)).one().await?;
    let row = row.ok_or_else(|| supplier_not_found(id))?;
    if !scope::chain(db, tenant, org).await?.contains(&row.org_id) {
        return Err(supplier_not_found(id));
    }
    if !row.active {
        return Err(Error::conflict(
            "inventory.supplier_off",
            "The supplier `{code}` is turned off.",
        )
        .with_param("code", &row.code));
    }
    Ok(row)
}
