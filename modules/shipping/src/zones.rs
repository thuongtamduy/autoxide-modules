//! Vùng giao: một tên và những tỉnh, xã trong đó. Sửa vùng thì mọi bảng phí đang dùng nó đổi theo ngay; đơn đã đặt đã chép phí nên không đổi.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Rate, Zone};
use crate::errors::{is_refusal, zone_not_found};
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

impl Area {
    fn written(&self) -> String {
        match &self.commune_code {
            Some(commune) => format!("{}/{commune}", self.province_code),
            None => self.province_code.clone(),
        }
    }

    fn read(raw: &str) -> Self {
        let (province, commune) = match raw.split_once('/') {
            Some((province, commune)) => (province, Some(commune.to_owned())),
            None => (raw, None),
        };
        Area { province_code: province.to_owned(), commune_code: commune }
    }
}

/// Tỉnh, xã của vùng, đúng thứ tự mã.
pub(crate) fn areas_of(zone: &Zone) -> Vec<Area> {
    zone.areas.split_whitespace().map(Area::read).collect()
}

fn written(areas: &[Area]) -> String {
    areas.iter().map(Area::written).collect::<Vec<_>>().join(" ")
}

fn view(zone: Zone) -> ZoneView {
    ZoneView { areas: areas_of(&zone), zone }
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
        // Mã nào có dấu `/` hay khoảng trắng thì không có trong danh mục, nên cách ghi ở `Zone::areas` không bao giờ nhập nhằng.
        if let Some(wrong) = areas.iter().find(|area| !known(area)) {
            let code: String = wrong.written().chars().take(40).collect();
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

    /// Tên của các nơi `areas` nêu, theo (mã tỉnh, mã xã); mã xã rỗng là chính tỉnh đó. Nơi không còn hiệu lực thì không có tên.
    pub(crate) async fn names_of(
        &self,
        areas: &[Area],
    ) -> Result<HashMap<(String, String), String>, Error> {
        let mut found = HashMap::new();
        for unit in self.addresses.provinces(COUNTRY, None).await? {
            found.insert((unit.code, String::new()), unit.name);
        }
        let divided = areas.iter().filter(|area| area.commune_code.is_some());
        let divided: BTreeSet<&str> = divided.map(|area| area.province_code.as_str()).collect();
        for province in divided {
            let units = match self.addresses.communes(COUNTRY, province, None).await {
                Err(error) if is_refusal(&error) => continue,
                other => other?,
            };
            for unit in units {
                found.insert((province.to_owned(), unit.code), unit.name);
            }
        }
        Ok(found)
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
        Ok(page.map(view))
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
        Ok(view(zone))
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
            areas: written(&input.areas),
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
            let after = Zone {
                name: input.name.clone(),
                areas: written(&input.areas),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Zone>().set(Zone::NAME, after.name.clone());
            let update = update.set(Zone::AREAS, after.areas.clone());
            let update = update.set(Zone::UPDATED_AT, after.updated_at);
            update.filter(Zone::ID.eq(id)).exec().await?;
            let was = ZoneSnapshot::of(&before, &areas_of(&before));
            let now = ZoneSnapshot::of(&after, &input.areas);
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
            transaction.delete::<Zone>().filter(Zone::ID.eq(id)).exec().await?;
            let change = Change::deleted(ZoneSnapshot::of(&before, &areas_of(&before)));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ghi_roi_doc_lai() {
        let area = |province: &str, commune: Option<&str>| Area {
            province_code: province.to_owned(),
            commune_code: commune.map(str::to_owned),
        };
        let areas = [area("01", None), area("01", Some("00004")), area("79", None)];
        assert_eq!(written(&areas), "01 01/00004 79");
        let back: Vec<Area> = written(&areas).split_whitespace().map(Area::read).collect();
        assert_eq!(back, areas);
    }
}
