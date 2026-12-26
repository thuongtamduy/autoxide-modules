//! Phần module khác hỏi: cài `api::Customers`.

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use uuid::Uuid;

use crate::api::{self, AddressChoice, CustomerAddress, CustomerGroup, Customers, IDS_MAX};
use crate::entity::{Address, Customer, Group, Merged, status};

pub(crate) struct Reader;

#[autoxide_kernel::async_trait]
impl Customers for Reader {
    async fn customers(
        &self,
        tenant: &TenantContext,
        ids: &[Uuid],
    ) -> Result<HashMap<Uuid, api::Customer>, Error> {
        if ids.len() > IDS_MAX {
            return Err(Error::internal("too many customers were asked for at once"));
        }
        let read = tenant.db().read_latest();
        let gone =
            read.find::<Merged>().filter(Merged::ID.is_in(ids.iter().copied())).all().await?;
        let now: HashMap<Uuid, Uuid> =
            gone.into_iter().map(|row| (row.id, row.customer_id)).collect();
        let kept = |id: &Uuid| now.get(id).copied().unwrap_or(*id);
        let rows = read.find::<Customer>().filter(Customer::ID.is_in(ids.iter().map(kept)));
        let known = with_groups(tenant, rows.all().await?).await?;
        let found = ids.iter().filter_map(|id| Some((*id, known.get(&kept(id))?.clone())));
        Ok(found.collect())
    }

    async fn by_account(
        &self,
        tenant: &TenantContext,
        user_id: Uuid,
    ) -> Result<Option<api::Customer>, Error> {
        let read = tenant.db().read_latest();
        let own = read.find::<Customer>().filter(Customer::USER_ID.eq(Some(user_id)));
        let own = own.one().await?.into_iter().collect();
        Ok(with_groups(tenant, own).await?.into_values().next())
    }

    async fn address(
        &self,
        tenant: &TenantContext,
        customer_id: Uuid,
        which: AddressChoice,
    ) -> Result<Option<CustomerAddress>, Error> {
        let read = tenant.db().read_latest();
        let merged = read.find::<Merged>().filter(Merged::ID.eq(customer_id)).one().await?;
        let customer = merged.map_or(customer_id, |merged| merged.customer_id);
        let wanted = match which {
            AddressChoice::DefaultShipping => Address::DEFAULT_SHIPPING.eq(true),
            AddressChoice::DefaultBilling => Address::DEFAULT_BILLING.eq(true),
            AddressChoice::Id(id) => Address::ID.eq(id),
        };
        let own = read.find::<Address>().filter(Address::CUSTOMER_ID.eq(customer));
        Ok(own.filter(wanted).one().await?.map(|row| CustomerAddress {
            id: row.id,
            recipient_name: row.recipient_name,
            recipient_phone: row.recipient_phone,
            country: row.country,
            province_code: row.province_code,
            province_name: row.province_name,
            commune_code: row.commune_code,
            commune_name: row.commune_name,
            line: row.line,
        }))
    }
}

async fn with_groups(
    tenant: &TenantContext,
    rows: Vec<Customer>,
) -> Result<HashMap<Uuid, api::Customer>, Error> {
    let read = tenant.db().read_latest();
    let groups = rows.iter().filter_map(|row| row.group_id);
    let groups = read.find::<Group>().filter(Group::ID.is_in(groups)).all().await?;
    let groups: HashMap<Uuid, CustomerGroup> = groups
        .into_iter()
        .map(|group| {
            let price_list_id = group.price_list_id;
            (group.id, CustomerGroup { id: group.id, name: group.name, price_list_id })
        })
        .collect();
    let shown = rows.into_iter().map(|row| {
        let customer = api::Customer {
            id: row.id,
            org_id: OrgId::from_uuid(row.org_id),
            user_id: row.user_id,
            name: row.name,
            email: row.email,
            phone: row.phone,
            locale: row.locale,
            blocked: row.status == status::BLOCKED,
            group: row.group_id.and_then(|id| groups.get(&id).cloned()),
        };
        (row.id, customer)
    });
    Ok(shown.collect())
}
