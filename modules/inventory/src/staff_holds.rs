//! Giữ hàng qua REST và MCP: cho quầy, hay cho hệ thống bán hàng bên ngoài gọi bằng API key. Cùng lệnh với `holds.rs`, thêm phần kiểm quyền ở nút bán.
//!
//! Khoá của những lần giữ này mang tiền tố [`OWNER`]. Lần giữ của module khác (`orders:…`) chỉ XEM được ở đây: nhả hay trừ nó sau lưng module đó
//! thì đơn và kho nói hai điều khác nhau.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::api::{Hold, HoldRequest, Quantity, ReturnRequest, Shortage};
use crate::book::Who;
use crate::entity::Reservation;
use crate::errors::{hold_not_found, not_enough};
use crate::permissions::{INVENTORY_READ, INVENTORY_WRITE};
use crate::provided::{one, with_lines};
use crate::service::{InventoryService, UNIT};

pub(crate) const OWNER: &str = "api";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaffHold {
    pub key: String,
    pub org_id: Option<Uuid>,
    pub lines: Vec<Quantity>,
    pub until: Option<Timestamp>,
    pub warehouse_id: Option<Uuid>,
    pub split: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaffReturn {
    pub key: String,
    pub lines: Vec<Quantity>,
    pub warehouse_id: Option<Uuid>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HoldFilter {
    pub status: Option<String>,
    pub key: Option<String>,
}

/// Khoá người gọi đặt, thành khoá trong bảng.
fn own_key(raw: &str) -> Result<String, Error> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Error::validation(vec![FieldError::new(
            "key",
            "required",
            "must not be empty",
        )]));
    }
    Ok(format!("{OWNER}:{raw}"))
}

fn short(missing: &[Shortage]) -> Error {
    let first = missing.first();
    let error = first.map_or_else(
        || Error::internal("a hold was refused without a reason"),
        |one| not_enough(one.variant_id, one.requested, one.available),
    );
    missing.iter().fold(error, |error, one| {
        error.with_field(
            FieldError::new(one.variant_id.to_string(), "short", "only {available} can be sold")
                .with_param("available", one.available),
        )
    })
}

impl InventoryService {
    pub(crate) async fn list_holds(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &HoldFilter,
        page: &PageRequest,
    ) -> Result<Page<Hold>, Error> {
        let no_owner: Option<Col<Reservation, Uuid>> = None;
        let allowed = principal.scope(&INVENTORY_READ, Reservation::ORG_ID, no_owner)?;
        let read = tenant.db().read_latest();
        let mut find = read.find::<Reservation>().filter(allowed);
        if let Some(status) = &filter.status {
            find = find.filter(Reservation::STATUS.eq(status.clone()));
        }
        if let Some(key) = &filter.key {
            find = find.filter(Reservation::KEY.eq(key.clone()));
        }
        let Page { data, pagination } = find.page(Reservation::ID, page).await?;
        Ok(Page { data: with_lines(&read, data).await?, pagination })
    }

    pub(crate) async fn get_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Hold, Error> {
        one(tenant, self.hold_to_read(tenant, principal, id).await?).await
    }

    async fn hold_to_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Reservation, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Reservation::ID.eq(id));
        let row = find.one().await?.ok_or_else(hold_not_found)?;
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hold_not_found).await?;
        Ok(row)
    }

    /// Khoá của lần giữ `id` mà người gọi được đụng tới.
    async fn own_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<String, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Reservation::ID.eq(id));
        let row = find.one().await?.ok_or_else(hold_not_found)?;
        // Nút của lần giữ và chủ của khoá không bao giờ đổi, nên kiểm trước transaction là đủ.
        UNIT.require_at(principal, &read, &INVENTORY_WRITE, row.org_id, hold_not_found).await?;
        if row.owner != OWNER {
            return Err(Error::conflict(
                "inventory.hold_owned",
                "This hold belongs to `{owner}`: change it there, not here.",
            )
            .with_param("owner", &row.owner));
        }
        Ok(row.key)
    }

    pub(crate) async fn create_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StaffHold,
    ) -> Result<Hold, Error> {
        let key = own_key(&input.key)?;
        let read = tenant.db().read_latest();
        let org_id = match input.org_id {
            Some(org_id) => OrgId::from_uuid(org_id),
            None => principal.default_unit(&read, &INVENTORY_WRITE).await?,
        };
        let target = scope::target(org_id.as_uuid());
        principal.require_write_at_unlocked(&read, &INVENTORY_WRITE, target).await?;
        let mut request = HoldRequest::new(&key, org_id, &input.lines);
        request.until = input.until;
        request.warehouse_id = input.warehouse_id;
        request.split = input.split;
        match self.hold_goods(tenant, &Who::of(principal), request).await? {
            Ok(row) => one(tenant, row).await,
            Err(missing) => Err(short(&missing)),
        }
    }

    pub(crate) async fn keep_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        until: Option<Timestamp>,
    ) -> Result<Hold, Error> {
        let key = self.own_hold(tenant, principal, id).await?;
        one(tenant, self.keep_hold(tenant, &Who::of(principal), &key, until).await?).await
    }

    pub(crate) async fn release_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Hold, Error> {
        let key = self.own_hold(tenant, principal, id).await?;
        one(tenant, self.release_hold(tenant, &Who::of(principal), &key).await?).await
    }

    pub(crate) async fn commit_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Hold, Error> {
        let key = self.own_hold(tenant, principal, id).await?;
        one(tenant, self.commit_hold(tenant, &Who::of(principal), &key).await?).await
    }

    pub(crate) async fn return_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: StaffReturn,
    ) -> Result<Hold, Error> {
        let hold_key = self.own_hold(tenant, principal, id).await?;
        let key = own_key(&input.key)?;
        if let Some(warehouse_id) = input.warehouse_id {
            // Kho khác với kho đã xuất: phải ghi được vào chính kho đó.
            let house = self.house_to_read(tenant, principal, warehouse_id).await?;
            let target = scope::target(house.org_id);
            let read = tenant.db().read_latest();
            principal.require_write_at_unlocked(&read, &INVENTORY_WRITE, target).await?;
        }
        let mut request = ReturnRequest::new(&key, &hold_key, &input.lines);
        request.warehouse_id = input.warehouse_id;
        one(tenant, self.take_back_goods(tenant, &Who::of(principal), request).await?).await
    }
}
