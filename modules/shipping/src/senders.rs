//! Nơi gửi hàng của một nút: hãng tới lấy ở đây, và tính phí từ đây. Nút chưa đặt thì theo nút trên gần nhất.

use autoxide_address::api::AddressInput;
use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Executor, Handle, InTenant, Queries, TenantKey};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use modules_common::{contact, scope};
use uuid::Uuid;

use crate::api::ParcelSender;
use crate::entity::Sender;
use crate::events::{SenderChanged, SenderSnapshot};
use crate::permissions::{SHIPPING_MANAGE, SHIPPING_READ};
use crate::service::{ShippingService, next_version};
use crate::text::{self, NAME_MAX};

pub(crate) struct SenderInput {
    pub name: String,
    pub phone: String,
    pub address: AddressInput,
}

/// Nơi gửi nút này đặt, và nơi gửi đang dùng (của nó hay của nút trên).
pub(crate) struct SenderView {
    pub org_id: Uuid,
    pub own: Option<Sender>,
    pub effective: Option<Sender>,
}

impl SenderView {
    /// Nút chưa đặt gì cũng có phiên bản, để lần đặt đầu cũng phải nêu nó.
    pub(crate) fn version(&self) -> Timestamp {
        self.own.as_ref().map_or(Timestamp::UNIX_EPOCH, |own| own.updated_at)
    }
}

fn nowhere() -> Error {
    Error::not_found("shipping.unit_not_found", "There is no such unit.")
}

impl ShippingService {
    pub(crate) async fn sender_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<SenderView, Error> {
        let read = tenant.db().read_latest();
        scope::read(principal, &read, &SHIPPING_READ, org, nowhere).await?;
        view(&read, tenant, org).await
    }

    pub(crate) async fn set_sender(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: Option<SenderInput>,
        expected: Option<Timestamp>,
    ) -> Result<SenderView, Error> {
        let mut problems = Vec::new();
        let row = match input {
            None => None,
            Some(input) => {
                let name = text::line("name", &input.name, NAME_MAX, &mut problems);
                let phone = contact::normalized_phone(input.phone.trim());
                if phone.is_none() {
                    problems.push(FieldError::new(
                        "phone",
                        "phone",
                        "must be a phone number, e.g. `0912 345 678` or `+84 912 345 678`",
                    ));
                }
                let place = match self.addresses.validate(input.address, "address.", None).await? {
                    Ok(place) => Some(place),
                    Err(wrong) => {
                        problems.extend(wrong);
                        None
                    }
                };
                place.zip(phone).map(|(place, phone)| Sender {
                    id: Uuid::now_v7(),
                    tenant_id: TenantKey::new(tenant.id()),
                    org_id: org,
                    name,
                    phone,
                    country: place.country,
                    province_code: place.province_code,
                    province_name: place.province_name,
                    commune_code: place.commune_code,
                    commune_name: place.commune_name,
                    line: place.line,
                    updated_at: Timestamp::now(),
                })
            }
        };
        text::finish(problems)?;
        let row = &row;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal.require_write_at(&transaction, &SHIPPING_MANAGE, scope::target(org)).await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            transaction.lock_key(&format!("shipping.sender:{org}")).await?;
            let find = transaction.find::<Sender>().filter(Sender::ORG_ID.eq(org));
            let before = find.one().await?;
            let version = before.as_ref().map_or(Timestamp::UNIX_EPOCH, |own| own.updated_at);
            if expected.is_some_and(|expected| expected != version) {
                return Err(version::changed());
            }
            transaction.delete::<Sender>().filter(Sender::ORG_ID.eq(org)).exec().await?;
            if let Some(row) = row {
                let row = Sender { updated_at: next_version(version), ..row.clone() };
                transaction.insert(row).exec().await?;
            }
            let event = SenderChanged(SenderSnapshot { org_id: org, set: row.is_some() });
            let subject = Some(format!("shipping.sender:{org}"));
            let who = Actor::from(principal);
            self.outbox.record(&transaction, tenant, who, subject, &event).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        view(&tenant.db().read_latest(), tenant, org).await
    }
}

async fn view<D: Queries + Executor + Handle<Access = InTenant>>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<SenderView, Error> {
    let effective = effective(db, tenant, org).await?;
    let own = effective.clone().filter(|row| row.org_id == org);
    Ok(SenderView { org_id: org, own, effective })
}

/// Nơi gửi của hàng bán ở nút `org`.
pub(crate) async fn effective<D: Queries + Executor + Handle<Access = InTenant>>(
    db: &D,
    tenant: &TenantContext,
    org: Uuid,
) -> Result<Option<Sender>, Error> {
    let chain = scope::chain(db, tenant, org).await?;
    let find = db.find::<Sender>().filter(Sender::ORG_ID.is_in(chain.iter().copied()));
    let mut rows = find.all().await?;
    let nearest = chain.iter().find_map(|unit| rows.iter().position(|row| row.org_id == *unit));
    Ok(nearest.map(|at| rows.swap_remove(at)))
}

impl From<Sender> for ParcelSender {
    fn from(row: Sender) -> Self {
        ParcelSender {
            name: row.name,
            phone: row.phone,
            country: row.country,
            province_code: row.province_code,
            province_name: row.province_name,
            commune_code: row.commune_code,
            commune_name: row.commune_name,
            line: row.line,
        }
    }
}
