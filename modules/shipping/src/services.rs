//! Cách giao: tên người mua thấy, ai giao, giới hạn cân nặng và giá trị, bật tắt theo nút. Phí ở `tariffs.rs`.

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Executor, Handle, InTenant, Queries, TenantKey, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Actor, Change};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::{Rate, Service, Switch, Tariff, inspection, kind};
use crate::errors::service_not_found;
use crate::events::{ServiceChanged, ServiceSnapshot, SwitchChanged, SwitchSnapshot};
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::service::{ShippingService, UNIT, next_version};
use crate::text::{self, AMOUNT_MAX, CODE_MAX, NAME_MAX};

/// Số cách giao tối đa của một nút.
const SERVICES_MAX: i64 = 100;
const POSITION_MAX: i64 = 10_000;
const DESCRIPTION_MAX: usize = 2000;
/// 100 tấn, 100 m: lớn hơn mọi kiện hàng thật, còn xa mới tràn số khi nhân.
pub(crate) const GRAMS_MAX: i64 = 100_000_000;
pub(crate) const LENGTH_MAX: i64 = 100_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServiceInput {
    pub kind: String,
    pub name: String,
    pub description: Option<String>,
    pub inspection: String,
    pub carrier: Option<String>,
    pub carrier_service: Option<String>,
    pub live_fee: bool,
    pub max_weight_grams: Option<i64>,
    pub max_length_mm: Option<i32>,
    pub max_goods_minor: Option<i64>,
    pub active: bool,
    pub position: i32,
}

impl ShippingService {
    /// `kept`: hãng cách giao đang có; giữ nguyên được cả khi bộ nối của nó đã gỡ, để còn sửa và tắt được.
    async fn check_service(
        &self,
        tenant: &TenantContext,
        input: ServiceInput,
        kept: Option<&str>,
    ) -> Result<ServiceInput, Error> {
        let mut problems = Vec::new();
        let given =
            |text: &Option<String>| text.as_deref().is_some_and(|one| !one.trim().is_empty());
        let kind = text::choice("kind", &input.kind, kind::ALL, &mut problems);
        let name = text::line("name", &input.name, NAME_MAX, &mut problems);
        let description = input.description.as_deref();
        let description = text::note("description", description, DESCRIPTION_MAX, &mut problems);
        let seen = &input.inspection;
        let inspection = text::choice("inspection", seen, inspection::ALL, &mut problems);
        let by_carrier = kind == kind::CARRIER;
        let carrier = input.carrier.as_deref().map(str::trim).filter(|name| !name.is_empty());
        let known = match carrier {
            None => false,
            Some(name) if Some(name) == kept => true,
            Some(name) => self.carriers.offered_one(tenant, name).await?.is_some(),
        };
        if by_carrier && !known {
            problems.push(FieldError::new(
                "carrier",
                "unknown",
                "must be the name of a carrier this server is connected to",
            ));
        }
        let only_carrier = [
            ("carrier", given(&input.carrier)),
            ("carrier_service", given(&input.carrier_service)),
            ("live_fee", input.live_fee),
        ];
        for (field, set) in only_carrier {
            if set && !by_carrier {
                problems.push(FieldError::new(
                    field,
                    "only_carrier",
                    "is only for a way to deliver of kind `carrier`",
                ));
            }
        }
        let code = input.carrier_service.as_deref();
        let carrier_service = text::optional("carrier_service", code, CODE_MAX, &mut problems);
        let weight = input.max_weight_grams;
        text::optional_range("max_weight_grams", weight, 1, GRAMS_MAX, &mut problems);
        let length = input.max_length_mm.map(Into::into);
        text::optional_range("max_length_mm", length, 1, LENGTH_MAX, &mut problems);
        let goods = input.max_goods_minor;
        text::optional_range("max_goods_minor", goods, 1, AMOUNT_MAX, &mut problems);
        text::range("position", input.position.into(), 0, POSITION_MAX, &mut problems);
        text::finish(problems)?;
        let carrier = carrier.map(str::to_owned);
        Ok(ServiceInput { kind, name, description, inspection, carrier, carrier_service, ..input })
    }

    pub(crate) async fn list_services(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<Service>, Error> {
        let no_owner: Option<Col<Service, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<Service>();
        let mut find = find.filter(principal.scope(&SHIPPING_READ, Service::ORG_ID, no_owner)?);
        if let Some(org) = org {
            find = find.filter(Service::ORG_ID.eq(org));
        }
        find.page_by(Service::POSITION, |row| row.position, Service::ID, page).await
    }

    pub(crate) async fn get_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<Service, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Service>().filter(Service::ID.eq(id));
        let row = find.one().await?.ok_or_else(service_not_found)?;
        scope::read(principal, &read, &SHIPPING_READ, row.org_id, service_not_found).await?;
        Ok(row)
    }

    pub(crate) async fn create_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
        input: ServiceInput,
    ) -> Result<Service, Error> {
        let input = self.check_service(tenant, input, None).await?;
        let org = self.unit_for(tenant, principal, org).await?;
        let now = Timestamp::now();
        let row = &Service {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            kind: input.kind,
            name: input.name,
            description: input.description,
            inspection: input.inspection,
            carrier: input.carrier,
            carrier_service: input.carrier_service,
            live_fee: input.live_fee,
            max_weight_grams: input.max_weight_grams,
            max_length_mm: input.max_length_mm,
            max_goods_minor: input.max_goods_minor,
            active: input.active,
            position: input.position,
            created_at: now,
            updated_at: now,
        };
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &SHIPPING_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            // Hai lệnh cùng đếm rồi cùng thêm thì vượt trần.
            transaction.lock_key(&format!("shipping.service:{org}")).await?;
            let own = transaction.find::<Service>().filter(Service::ORG_ID.eq(org));
            if own.count().await? >= SERVICES_MAX {
                return Err(Error::conflict(
                    "shipping.too_many_services",
                    "A unit has at most {max} ways to deliver.",
                )
                .with_param("max", SERVICES_MAX));
            }
            transaction.insert(row.clone()).exec().await?;
            let change = Change::created(ServiceSnapshot::of(row));
            self.service_event(&transaction, tenant, principal, row.id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(row.clone())
    }

    /// Nút của thứ sắp tạo: nút được nêu, hay nút duy nhất người gọi quản lý.
    pub(crate) async fn unit_for(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Option<Uuid>,
    ) -> Result<Uuid, Error> {
        if let Some(org) = org {
            return Ok(org);
        }
        let read = tenant.db().read_latest();
        Ok(principal.default_unit(&read, &SHIPPING_MANAGE).await?.as_uuid())
    }

    pub(crate) async fn update_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        input: ServiceInput,
        expected: Option<Timestamp>,
    ) -> Result<Service, Error> {
        let read = tenant.db().read_latest();
        let seen = read.find::<Service>().filter(Service::ID.eq(id)).one().await?;
        let kept = seen.and_then(|service| service.carrier);
        let input = &self.check_service(tenant, input, kept.as_deref()).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_service(&transaction, principal, id, expected).await?;
            // Kiện, bảng phí và lời hứa với người mua đều dựa vào ai giao: loại khác thì là một cách giao khác.
            if input.kind != before.kind {
                return Err(Error::validation(vec![FieldError::new(
                    "kind",
                    "fixed",
                    "cannot change: add another way to deliver and turn this one off",
                )]));
            }
            let after = Service {
                name: input.name.clone(),
                description: input.description.clone(),
                inspection: input.inspection.clone(),
                carrier: input.carrier.clone(),
                carrier_service: input.carrier_service.clone(),
                live_fee: input.live_fee,
                max_weight_grams: input.max_weight_grams,
                max_length_mm: input.max_length_mm,
                max_goods_minor: input.max_goods_minor,
                active: input.active,
                position: input.position,
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Service>();
            let update = update
                .set(Service::NAME, after.name.clone())
                .set(Service::DESCRIPTION, after.description.clone())
                .set(Service::INSPECTION, after.inspection.clone())
                .set(Service::CARRIER, after.carrier.clone())
                .set(Service::CARRIER_SERVICE, after.carrier_service.clone())
                .set(Service::LIVE_FEE, after.live_fee)
                .set(Service::MAX_WEIGHT_GRAMS, after.max_weight_grams)
                .set(Service::MAX_LENGTH_MM, after.max_length_mm)
                .set(Service::MAX_GOODS_MINOR, after.max_goods_minor)
                .set(Service::ACTIVE, after.active)
                .set(Service::POSITION, after.position)
                .set(Service::UPDATED_AT, after.updated_at);
            update.filter(Service::ID.eq(id)).exec().await?;
            let change = Change::updated(ServiceSnapshot::of(&before), ServiceSnapshot::of(&after));
            self.service_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await?;
            Ok(after)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Xoá cả bảng phí và chỗ bật tắt của nó. Đơn và kiện đã chép tên, phí, hãng, nên không ảnh hưởng gì.
    pub(crate) async fn delete_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_service(&transaction, principal, id, expected).await?;
            let tariffs = transaction.sub(Tariff::ID).filter(Tariff::SERVICE_ID.eq(id));
            let delete = transaction.delete::<Rate>();
            delete.filter(Rate::TARIFF_ID.in_sub(tariffs)).exec().await?;
            transaction.delete::<Tariff>().filter(Tariff::SERVICE_ID.eq(id)).exec().await?;
            transaction.delete::<Switch>().filter(Switch::SERVICE_ID.eq(id)).exec().await?;
            transaction.delete::<Service>().filter(Service::ID.eq(id)).exec().await?;
            let change = Change::deleted(ServiceSnapshot::of(&before));
            self.service_event(&transaction, tenant, principal, id, change).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Nút `org` tự bật (`Some(true)`), tắt (`Some(false)`) một cách giao của nút trên, hay thôi nói riêng (`None`).
    pub(crate) async fn switch_service(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        org: Uuid,
        active: Option<bool>,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Quyền ở nút đang bật tắt, không ở nút của cách giao: cửa hàng tự quyết phần mình.
            principal.require_write_at(&transaction, &SHIPPING_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            let find = transaction.find::<Service>().filter(Service::ID.eq(id));
            let service = find.for_update().one().await?.ok_or_else(service_not_found)?;
            // Cách giao của nhánh khác thì với nút này là không có.
            if !scope::chain(&transaction, tenant, org).await?.contains(&service.org_id) {
                return Err(service_not_found());
            }
            if service.org_id == org {
                // Ở chính nút của cách giao thì chỉ có MỘT chỗ nói bật hay tắt: cột `active` của nó.
                let after = turned(&service, active)?;
                if after.active == service.active {
                    return Ok(());
                }
                let update = transaction.update::<Service>().set(Service::ACTIVE, after.active);
                let update = update.set(Service::UPDATED_AT, after.updated_at);
                update.filter(Service::ID.eq(id)).exec().await?;
                let old = ServiceSnapshot::of(&service);
                let change = Change::updated(old, ServiceSnapshot::of(&after));
                self.service_event(&transaction, tenant, principal, id, change).await?;
                return transaction.commit().await;
            }
            let own = || Switch::SERVICE_ID.eq(id);
            let find = transaction.find::<Switch>().filter(own()).filter(Switch::ORG_ID.eq(org));
            let before = find.one().await?;
            if before.as_ref().map(|row| row.active) == active {
                return Ok(());
            }
            let delete = transaction.delete::<Switch>();
            delete.filter(own()).filter(Switch::ORG_ID.eq(org)).exec().await?;
            if let Some(active) = active {
                let row = Switch {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: org,
                    service_id: id,
                    active,
                    updated_at: Timestamp::now(),
                };
                transaction.insert(row).exec().await?;
            }
            let was = before.map(|row| row.active);
            let snapshot = |active| SwitchSnapshot { service_id: id, org_id: org, active };
            let change = Change::updated(snapshot(was), snapshot(active));
            let subject = Some(format!("shipping.service:{id}"));
            let event = SwitchChanged(change);
            let who = Actor::from(principal);
            self.outbox.record(&transaction, tenant, who, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Những nút nói riêng về các cách giao `ids`, theo cách giao.
    pub(crate) async fn switches_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, Vec<Switch>>, Error> {
        let no_owner: Option<Col<Switch, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<Switch>();
        let find = find.filter(principal.scope(&SHIPPING_READ, Switch::ORG_ID, no_owner)?);
        let find = find.filter(Switch::SERVICE_ID.is_in(ids.iter().copied()));
        let mut found: HashMap<Uuid, Vec<Switch>> = HashMap::new();
        for row in find.order_asc(Switch::ID).limit(1000).all().await? {
            found.entry(row.service_id).or_default().push(row);
        }
        Ok(found)
    }

    async fn service_event(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        change: Change<ServiceSnapshot>,
    ) -> Result<(), Error> {
        let subject = Some(format!("shipping.service:{id}"));
        let event = ServiceChanged(change);
        self.outbox.record(transaction, tenant, Actor::from(principal), subject, &event).await
    }
}

fn turned(service: &Service, active: Option<bool>) -> Result<Service, Error> {
    let Some(active) = active else {
        return Err(Error::validation(vec![FieldError::new(
            "active",
            "required",
            "is required at the unit of the way to deliver itself",
        )]));
    };
    Ok(Service { active, updated_at: next_version(service.updated_at), ..service.clone() })
}

/// Cách giao `id`, đã khoá, người gọi quản lý được nó, đúng phiên bản.
pub(crate) async fn lock_service(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<Service, Error> {
    let find = transaction.find::<Service>().filter(Service::ID.eq(id));
    let row = find.for_update().one().await?.ok_or_else(service_not_found)?;
    let hidden = service_not_found;
    UNIT.require_write_at(principal, transaction, &SHIPPING_MANAGE, row.org_id, hidden).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    Ok(row)
}

/// Các cách giao đang bật khi bán ở nút `org`, đúng thứ tự người mua thấy.
pub(crate) async fn offered<D: Queries + Executor + Handle<Access = InTenant>>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<Vec<Service>, Error> {
    let chain = scope::chain(db, tenant, org).await?;
    let find = db.find::<Service>().filter(Service::ORG_ID.is_in(chain.iter().copied()));
    let services = find.order_asc(Service::POSITION).order_asc(Service::ID).all().await?;
    let find = db.find::<Switch>().filter(Switch::ORG_ID.is_in(chain.iter().copied()));
    let switches = find.all().await?;
    // `chain` đi từ nút bán lên gốc: nút nói riêng đầu tiên gặp được là nút gần nhất.
    let active = |service: &Service| {
        let said = chain.iter().find_map(|unit| {
            switches.iter().find(|one| one.service_id == service.id && one.org_id == *unit)
        });
        said.map_or(service.active, |one| one.active)
    };
    Ok(services.into_iter().filter(active).collect())
}
