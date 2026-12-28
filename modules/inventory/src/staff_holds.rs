//! Giữ hàng qua REST và MCP: cho quầy, hay cho hệ thống bán hàng bên ngoài gọi bằng API key. Cùng lệnh với `holds.rs`, thêm phần kiểm quyền ở nút bán.
//!
//! Bên giữ của những lần này là [`REST`], khoá theo từng nút bán (`keys.rs`). Lần giữ của module khác (`orders`) chỉ XEM được ở đây: nhả hay trừ nó sau lưng module đó
//! thì đơn và kho nói hai điều khác nhau. Trừ lần giữ mà đơn đã ở khách khác ([`left_behind`]): người của kho nhả được.

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantLatest};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::api::{Hold, HoldKey, HoldRequest, Piece, Quantity, ReturnRequest, Shortage};
use crate::book::Who;
use crate::entity::{Reservation, ReservationLine};
use crate::errors::{approvable, hold_key_in_use, hold_not_found, not_enough};
use crate::goods::bundles;
use crate::holds::asked_before;
use crate::keys::{Key, REST, freed};
use crate::permissions::{INVENTORY_MANAGE, INVENTORY_READ, INVENTORY_WRITE};
use crate::provided::{one, with_lines};
use crate::serials::NamedPieces;
use crate::service::{InventoryService, UNIT};
use crate::standing::lines_of;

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
    pub serials: Vec<NamedPieces>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StaffChange {
    pub lines: Vec<Quantity>,
    pub warehouse_id: Option<Uuid>,
    pub split: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct HoldFilter {
    pub status: Option<String>,
    pub key: Option<String>,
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

/// Lần giữ mà nút BÁN không còn ở khách này (nhánh đã tách ra, hay chính khách này được tách ra): đơn ở khách kia, nên không module nào ở đây lo cho nó, và
/// người của các kho có hàng của nó làm thay. Trả các nút đó; lần giữ không có dòng nào (dịch vụ, hàng số) thì nút gốc. `None`: lần giữ bình thường.
async fn left_behind(
    read: &TenantLatest<'_>,
    tenant: &TenantContext,
    row: &Reservation,
) -> Result<Option<BTreeSet<Uuid>>, Error> {
    if !scope::standing(read, tenant, [row.org_id]).await?.is_empty() {
        return Ok(None);
    }
    let lines = lines_of(read, row.id).await?;
    let units: BTreeSet<Uuid> = lines.into_iter().map(|line| line.org_id).collect();
    let root = || BTreeSet::from([root_of(tenant.id()).as_uuid()]);
    Ok(Some(if units.is_empty() { root() } else { units }))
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
        for unit in left_behind(&read, tenant, &row).await?.unwrap_or_default() {
            if scope::allows(principal, &read, &INVENTORY_READ, unit).await? {
                return Ok(row);
            }
        }
        scope::read(principal, &read, &INVENTORY_READ, row.org_id, hold_not_found).await?;
        Ok(row)
    }

    /// Khoá của lần giữ `id` mà người gọi được đụng tới.
    async fn own_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Key, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Reservation::ID.eq(id));
        let row = find.one().await?.ok_or_else(hold_not_found)?;
        // Nút của lần giữ và chủ của khoá không bao giờ đổi, nên kiểm trước transaction là đủ.
        UNIT.require_at(principal, &read, &INVENTORY_WRITE, row.org_id, hold_not_found).await?;
        // Khoá đã trả thì module kia không tìm ra lần giữ này nữa. Gộp về, nó có thể mang theo phần còn giữ từ khách kia: chỉ người ở đây lo được cho nó.
        if row.owner != REST && row.key != freed(row.id) {
            return Err(Error::conflict(
                "inventory.hold_owned",
                "This hold belongs to `{owner}`: change it there, not here.",
            )
            .with_param("owner", &row.owner));
        }
        Ok(Key::of(&row))
    }

    pub(crate) async fn create_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: StaffHold,
    ) -> Result<Hold, Error> {
        let read = tenant.db().read_latest();
        let org_id = match input.org_id {
            Some(org_id) => OrgId::from_uuid(org_id),
            None => principal.default_unit(&read, &INVENTORY_WRITE).await?,
        };
        let target = scope::target(org_id.as_uuid());
        principal.require_write_at_unlocked(&read, &INVENTORY_WRITE, target).await?;
        // Sau khi kiểm quyền ở nút đó: khoá chỉ có nghĩa trong nút.
        let key = Key::of_unit(org_id.as_uuid(), &input.key)?;
        // Lệnh gọi lại ra lần giữ cũ, dù hàng vừa thôi bán ở đây.
        if read.find::<Reservation>().filter(key.filter()).one().await?.is_none() {
            let wanted = input.lines.iter().map(|line| line.variant_id);
            self.goods(tenant, wanted)
                .await?
                .ensure_visible_at(self.catalog.as_ref(), tenant, principal, org_id.as_uuid())
                .await?;
        }
        let named = HoldKey::new(REST, &key.key);
        let mut request = HoldRequest::new(named, org_id, &input.lines);
        request.until = input.until;
        request.warehouse_id = input.warehouse_id;
        request.split = input.split;
        match self.hold_goods(tenant, &Who::of(principal), &key, request).await? {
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
        let who = &Who::of(principal);
        let read = tenant.db().read_latest();
        let find = read.find::<Reservation>().filter(Reservation::ID.eq(id));
        let row = find.one().await?.ok_or_else(hold_not_found)?;
        let Some(units) = left_behind(&read, tenant, &row).await? else {
            let key = self.own_hold(tenant, principal, id).await?;
            return one(tenant, self.release_hold(tenant, who, &key).await?).await;
        };
        for unit in units {
            UNIT.require_at(principal, &read, &INVENTORY_WRITE, unit, hold_not_found).await?;
        }
        one(tenant, self.release_hold(tenant, who, &Key::of(&row)).await?).await
    }

    /// Trả khoá của một lần giữ bị bỏ lại ([`left_behind`]), để hai khách tách từ một gộp về được khi đơn đã giữ lại hàng bằng cùng khoá.
    pub(crate) async fn free_left_key(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Hold, Error> {
        // Trước khi tìm: người không đọc được kho nào thì có hay không có lần giữ này cũng nhận cùng câu trả lời.
        principal.may_attempt(&INVENTORY_READ)?;
        approvable(principal)?;
        let row = self.hold_to_read(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let units = left_behind(&read, tenant, &row).await?;
        for unit in units.clone().unwrap_or_else(|| BTreeSet::from([row.org_id])) {
            UNIT.require_at(principal, &read, &INVENTORY_MANAGE, unit, hold_not_found).await?;
        }
        if units.is_none() {
            return Err(hold_key_in_use(&row.key));
        }
        one(tenant, self.free_hold_key(tenant, &Who::of(principal), id).await?).await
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

    pub(crate) async fn commit_staff_part(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        part_key: &str,
        lines: &[Quantity],
    ) -> Result<Hold, Error> {
        let key = self.own_hold(tenant, principal, id).await?;
        let who = Who::of(principal);
        one(tenant, self.commit_part(tenant, &who, &key, part_key, lines).await?).await
    }

    pub(crate) async fn change_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: StaffChange,
    ) -> Result<Hold, Error> {
        let key = self.own_hold(tenant, principal, id).await?;
        let read = tenant.db().read_latest();
        let row = read.find::<Reservation>().filter(Reservation::ID.eq(id)).one().await?;
        let row = row.ok_or_else(hold_not_found)?;
        // Giữ thêm hàng là bán thêm: nút bán đang khoá thì không, như lúc lập.
        let target = scope::target(row.org_id);
        principal.require_write_at_unlocked(&read, &INVENTORY_WRITE, target).await?;
        // Món đơn đang có thì không xét lại, lấy thêm cũng vậy: đơn đã bán món đó.
        let mut kept = asked_before(&row.asked);
        // Cả từng món của combo: khách có thể chỉ lấy một món trong đó. Dịch vụ, hàng số không có dòng giữ nên hỏi danh mục; hàng phải lấy từ kho thì chỉ tin dòng giữ, vì combo có thể
        // đã đổi món sau khi đơn giữ hàng.
        let asked: Vec<Uuid> = kept.iter().copied().collect();
        let combos = bundles(self.catalog.as_ref(), tenant, &asked).await?;
        let parts: BTreeSet<Uuid> = combos.into_values().flatten().map(|(id, _)| id).collect();
        let known = self.goods(tenant, parts.iter().copied()).await?;
        kept.extend(parts.into_iter().filter(|id| !known.is_tracked(*id)));
        let find = read.find::<ReservationLine>().filter(ReservationLine::RESERVATION_ID.eq(id));
        let lines = find.select((ReservationLine::VARIANT_ID,)).all().await?;
        kept.extend(lines.into_iter().map(|(id,)| id));
        let new = input.lines.iter().map(|line| line.variant_id).filter(|id| !kept.contains(id));
        let goods = self.goods(tenant, new).await?;
        goods.ensure_visible_at(self.catalog.as_ref(), tenant, principal, row.org_id).await?;
        let named = HoldKey::new(REST, &key.key);
        let mut request = HoldRequest::new(named, OrgId::from_uuid(row.org_id), &input.lines);
        request.warehouse_id = input.warehouse_id;
        request.split = input.split;
        match self.change_hold(tenant, &Who::of(principal), &key, request).await? {
            Ok(row) => one(tenant, row).await,
            Err(missing) => Err(short(&missing)),
        }
    }

    pub(crate) async fn return_staff_hold(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: StaffReturn,
    ) -> Result<Hold, Error> {
        let hold = self.own_hold(tenant, principal, id).await?;
        if let Some(warehouse_id) = input.warehouse_id {
            // Kho khác với kho đã xuất: phải ghi được vào chính kho đó.
            let house = self.house_to_read(tenant, principal, warehouse_id).await?;
            let target = scope::target(house.org_id);
            let read = tenant.db().read_latest();
            principal.require_write_at_unlocked(&read, &INVENTORY_WRITE, target).await?;
        }
        let mut request =
            ReturnRequest::new(input.key.trim(), HoldKey::new(REST, &hold.key), &input.lines);
        request.warehouse_id = input.warehouse_id;
        let pieces = input.serials.iter().flat_map(|line| {
            let codes = line.codes.iter();
            codes.map(|code| Piece { variant_id: line.variant_id, code })
        });
        let pieces: Vec<Piece<'_>> = pieces.collect();
        request.serials = &pieces;
        one(tenant, self.take_back_goods(tenant, &Who::of(principal), &hold, request).await?).await
    }
}
