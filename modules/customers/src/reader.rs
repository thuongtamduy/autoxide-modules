//! Phần module khác hỏi: cài `api::Customers`.

use std::collections::HashMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::Date;
use uuid::Uuid;

use crate::api::{
    self, AddressChoice, CustomerAddress, CustomerGroup, CustomerTier, Customers, IDS_MAX,
};
use crate::entity::{Address, Customer, Group, Merged, status};
use crate::law::today;
use crate::loyalty::entity::Member;
use crate::loyalty::joining::known_minor;
use crate::loyalty::law;
use crate::loyalty::orders::Plan;
use crate::loyalty::program::rules_on;

pub(crate) struct Reader {
    pub plan: Plan,
}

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
        let known = self.with_groups(tenant, rows.all().await?).await?;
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
        Ok(self.with_groups(tenant, own).await?.into_values().next())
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

impl Reader {
    async fn with_groups(
        &self,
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
        let today = today();
        let members = read.find::<Member>();
        let members = members.filter(Member::CUSTOMER_ID.is_in(rows.iter().map(|row| row.id)));
        let members: HashMap<Uuid, Member> =
            members.all().await?.into_iter().map(|one| (one.customer_id, one)).collect();
        let tiers = self.tiers(tenant, &members, today).await?;
        let adults_only: Vec<String> =
            law::adults_only(today)?.into_iter().map(str::to_owned).collect();
        let mut shown = HashMap::with_capacity(rows.len());
        for row in rows {
            let young = known_minor(row.birth_date, members.get(&row.id), today)?;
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
                tier: tiers.get(&row.id).cloned(),
                no_promotion_groups: if young { adults_only.clone() } else { Vec::new() },
            };
            shown.insert(row.id, customer);
        }
        Ok(shown)
    }

    /// Hạng của từng khách theo quy tắc hôm nay. Khách không phải hội viên thì vắng mặt.
    async fn tiers(
        &self,
        tenant: &TenantContext,
        members: &HashMap<Uuid, Member>,
        today: Date,
    ) -> Result<HashMap<Uuid, CustomerTier>, Error> {
        let live = || members.values().filter(|one| one.left_at.is_none() && one.tier_id.is_some());
        // Gói không có module này thì lượt xét hạng hằng ngày không chạy, không ai xem hay sửa được hạng: coi như không có hạng.
        if live().next().is_none() || !self.plan.holds(tenant).await? {
            return Ok(HashMap::new());
        }
        let read = tenant.db().read_latest();
        let Some(rules) = rules_on(&read, today).await? else { return Ok(HashMap::new()) };
        let mut named = HashMap::new();
        for member in live() {
            let Some(tier) = rules.tier(member.tier_id) else { continue };
            let banned = law::banned_groups(today, member.is_adult(today))?;
            let shown = CustomerTier {
                id: tier.tier_id,
                name: tier.name.clone(),
                rank: tier.rank,
                // Giá của hạng là quyền lợi của chương trình: chương trình ngừng thì hết.
                price_list_id: tier.price_list_id.filter(|_| rules.open_on(today)),
                full_price_groups: banned.into_iter().map(str::to_owned).collect(),
            };
            named.insert(member.customer_id, shown);
        }
        Ok(named)
    }
}
