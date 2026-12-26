//! Vùng giao: một tên và những tỉnh, xã trong đó. Sửa vùng thì mọi bảng phí đang dùng nó đổi theo ngay; đơn đã đặt đã chép phí nên không đổi.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Handle, InTenant, Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Rate, Zone, ZoneArea};
use crate::errors::zone_not_found;
use crate::events::{ZoneChanged, ZoneSnapshot};
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::service::{ShippingService, UNIT, next_version};
use crate::text::{self, NAME_MAX};

const ZONES_MAX: i64 = 200;
/// Cả nước có 3.321 xã; vùng liệt kê từng xã của vài tỉnh vẫn vừa.
pub(crate) const AREAS_MAX: usize = 1000;
const COUNTRY: &str = "VN";

/// Một tỉnh, hay một xã của nó.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Area {
    pub province_code: String,
    pub commune_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZoneInput {
    pub name: String,
    pub areas: Vec<Area>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZoneView {
    pub zone: Zone,
    pub areas: Vec<Area>,
}

fn area(row: ZoneArea) -> Area {
    let commune_code = Some(row.commune_code).filter(|code| !code.is_empty());
    Area { province_code: row.province_code, commune_code }
}

impl ShippingService {
    /// Mã phải có thật trong danh mục hành chính hôm nay. Hỏi trước transaction.
    async fn check_zone(&self, input: ZoneInput) -> Result<ZoneInput, Error> {
        let mut problems = Vec::new();
        let name = text::line("name", &input.name, NAME_MAX, &mut problems);
        let areas: BTreeSet<Area> = input
            .areas
            .into_iter()
            .map(|area| Area {
                province_code: area.province_code.trim().to_owned(),
                commune_code: area
                    .commune_code
                    .map(|code| code.trim().to_owned())
                    .filter(|code| !code.is_empty()),
            })
            .collect();
        if areas.is_empty() || areas.len() > AREAS_MAX {
            problems.push(
                FieldError::new("areas", "length", "must have 1 to {max} places")
                    .with_param("max", AREAS_MAX),
            );
            return Err(Error::validation(problems));
        }
        let provinces = self.addresses.provinces(COUNTRY, None).await?;
        let provinces: HashSet<String> = provinces.into_iter().map(|unit| unit.code).collect();
        let mut communes: HashMap<&str, HashSet<String>> = HashMap::new();
        for area in areas.iter().filter(|area| area.commune_code.is_some()) {
            let province = area.province_code.as_str();
            if provinces.contains(province) && !communes.contains_key(province) {
                let units = self.addresses.communes(COUNTRY, province, None).await?;
                communes.insert(province, units.into_iter().map(|unit| unit.code).collect());
            }
        }
        let known = |area: &&Area| match &area.commune_code {
            None => provinces.contains(&area.province_code),
            Some(code) => communes
                .get(area.province_code.as_str())
                .is_some_and(|communes| communes.contains(code)),
        };
        if let Some(wrong) = areas.iter().find(|area| !known(area)) {
            let mut code = wrong.province_code.clone();
            if let Some(commune) = &wrong.commune_code {
                code = format!("{code}/{commune}");
            }
            let code: String = code.chars().take(40).collect();
            problems.push(
                FieldError::new(
                    "areas",
                    "unknown",
                    "must name provinces and communes in force today; `{code}` is not one",
                )
                .with_param("code", code),
            );
        }
        text::finish(problems)?;
        Ok(ZoneInput { name, areas: areas.into_iter().collect() })
    }

    pub(crate) async fn list_zones(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<ZoneView>, Error> {
        let no_owner: Option<Col<Zone, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<Zone>();
        let mut find = find.filter(principal.scope(&SHIPPING_READ, Zone::ORG_ID, no_owner)?);
        if let Some(org) = org {
            find = find.filter(Zone::ORG_ID.eq(org));
        }
        let page = find.page(Zone::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|zone| zone.id).collect();
        let mut areas = areas_of(&read, &ids).await?;
        Ok(page.map(|zone| ZoneView { areas: areas.remove(&zone.id).unwrap_or_default(), zone }))
    }

    pub(crate) async fn get_zone(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<ZoneView, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Zone>().filter(Zone::ID.eq(id));
        let zone = find.one().await?.ok_or_else(zone_not_found)?;
        scope::read(principal, &read, &SHIPPING_READ, zone.org_id, zone_not_found).await?;
        let areas = areas_of(&read, &[id]).await?.remove(&id).unwrap_or_default();
        Ok(ZoneView { zone, areas })
    }

    pub(crate) async fn create_zone(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: ZoneInput,
    ) -> Result<ZoneView, Error> {
        let input = &self.check_zone(input).await?;
        let org = self.unit_for(tenant, principal, org).await?;
        let now = Timestamp::now();
        let zone = &Zone {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            name: input.name.clone(),
            created_at: now,
            updated_at: now,
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &SHIPPING_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            transaction.lock_key(&format!("shipping.zone:{org}")).await?;
            let own = transaction.find::<Zone>().filter(Zone::ORG_ID.eq(org));
            if own.count().await? >= ZONES_MAX {
                return Err(Error::conflict(
                    "shipping.too_many_zones",
                    "A unit has at most {max} delivery zones.",
                )
                .with_param("max", ZONES_MAX));
            }
            transaction.insert(zone.clone()).exec().await?;
            write_areas(&transaction, zone, &input.areas).await?;
            let change = Change::created(ZoneSnapshot::of(zone, &input.areas));
            self.zone_event(&transaction, tenant, principal, zone.id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(ZoneView { zone: zone.clone(), areas: input.areas.clone() })
    }

    pub(crate) async fn update_zone(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: ZoneInput,
        expected: Option<Timestamp>,
    ) -> Result<ZoneView, Error> {
        let input = &self.check_zone(input).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_zone(&transaction, principal, id, expected).await?;
            let was = areas_of(&transaction, &[id]).await?.remove(&id).unwrap_or_default();
            let after = Zone {
                name: input.name.clone(),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Zone>().set(Zone::NAME, after.name.clone());
            let update = update.set(Zone::UPDATED_AT, after.updated_at);
            update.filter(Zone::ID.eq(id)).exec().await?;
            transaction.delete::<ZoneArea>().filter(ZoneArea::ZONE_ID.eq(id)).exec().await?;
            write_areas(&transaction, &after, &input.areas).await?;
            let (was, now) =
                (ZoneSnapshot::of(&before, &was), ZoneSnapshot::of(&after, &input.areas));
            let change = Change::updated(was, now);
            self.zone_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await?;
            Ok(ZoneView { zone: after, areas: input.areas.clone() })
        };
        tenant.db().write_with_retry(work).await
    }

    /// Bảng phí nào còn dùng thì không xoá được: mất vùng thì dòng phí đó thành "mọi nơi" hay biến mất, cách nào cũng sai tiền.
    pub(crate) async fn delete_zone(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_zone(&transaction, principal, id, expected).await?;
            let used = transaction.find::<Rate>().filter(Rate::ZONE_ID.eq(Some(id)));
            if used.exists().await? {
                return Err(Error::conflict(
                    "shipping.zone_in_use",
                    "A fee table uses this zone. Delete the ways to deliver that use it, or keep the zone.",
                ));
            }
            let was = areas_of(&transaction, &[id]).await?.remove(&id).unwrap_or_default();
            transaction.delete::<ZoneArea>().filter(ZoneArea::ZONE_ID.eq(id)).exec().await?;
            transaction.delete::<Zone>().filter(Zone::ID.eq(id)).exec().await?;
            let change = Change::deleted(ZoneSnapshot::of(&before, &was));
            self.zone_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    async fn zone_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change<ZoneSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("shipping.zone:{id}"));
        let event = ZoneChanged(change);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

/// Tỉnh, xã của các vùng `ids`, theo vùng, đúng thứ tự mã.
pub(crate) async fn areas_of<D: Queries + Handle<Access = InTenant>>(
    db: &D,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Area>>, Error> {
    let find = db.find::<ZoneArea>().filter(ZoneArea::ZONE_ID.is_in(ids.iter().copied()));
    let find = find.order_asc(ZoneArea::PROVINCE_CODE).order_asc(ZoneArea::COMMUNE_CODE);
    let mut found: HashMap<Uuid, Vec<Area>> = HashMap::new();
    for row in find.all().await? {
        found.entry(row.zone_id).or_default().push(area(row));
    }
    Ok(found)
}

async fn write_areas(transaction: &TenantTx, zone: &Zone, areas: &[Area]) -> Result<(), Error> {
    let rows = areas.iter().map(|area| ZoneArea {
        id: Uuid::now_v7(),
        tenant_id: zone.tenant_id,
        zone_id: zone.id,
        province_code: area.province_code.clone(),
        commune_code: area.commune_code.clone().unwrap_or_default(),
    });
    transaction.insert_many(rows).exec().await.map(drop)
}

async fn lock_zone(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Zone, Error> {
    let find = transaction.find::<Zone>().filter(Zone::ID.eq(id));
    let row = find.for_update().one().await?.ok_or_else(zone_not_found)?;
    let hidden = zone_not_found;
    UNIT.require_write_at(principal, transaction, &SHIPPING_MANAGE, row.org_id, hidden).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}
