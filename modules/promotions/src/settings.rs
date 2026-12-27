//! Cách dùng chung khuyến mại của một nút, và ai là thương nhân thực hiện. Mỗi nút đặt phần của mình; chỗ bỏ trống lấy của nút trên gần nhất, rồi tới mặc định ở đây.
//!
//! Tách khách thì core chép phần của các nút trên xuống nút gốc mới, nên một nút có thể có nhiều dòng: dòng của chính nó, rồi các bản chép từ gần tới xa. Đặt lại là thay hết. Gộp về
//! thì bản chép bị bỏ vì khách nhận còn giữ bản gốc (cùng ID).

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{AcceptedBy, Executor, Queries, Tenant, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::Timestamp;
use modules_common::scope;
use uuid::Uuid;

use crate::entity::Settings;
use crate::events::SettingsChanged;
use crate::permissions::{PROMOTIONS_MANAGE, PROMOTIONS_READ};
use crate::service::{PromotionService, next_version, unchanged};
use crate::text;

/// Một mã mỗi đơn, tới khi cửa hàng cho cộng thêm: cộng dồn mã là chỗ dễ lỗ nhất.
const MAX_CODES: i32 = 1;
const CODES_MAX: i64 = 10;

/// Phần phép tính dùng.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sharing {
    /// Phần vạn tiền hàng; `None`: không đặt trần riêng.
    pub max_percent: Option<i32>,
    pub max_codes: usize,
}

/// Thương nhân thực hiện khuyến mại, theo Luật Thương mại Điều 97.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Seller {
    pub name: Option<String>,
    pub address: Option<String>,
    pub phone: Option<String>,
    pub area: Option<String>,
}

impl Seller {
    pub(crate) fn is_complete(&self) -> bool {
        [&self.name, &self.address, &self.phone, &self.area].iter().all(|one| one.is_some())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct SettingsInput {
    /// `30`, `12.5`.
    pub max_percent: Option<String>,
    pub max_codes: Option<i32>,
    pub seller: Seller,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettingsView {
    pub org_id: Uuid,
    pub own: Option<Settings>,
    pub sharing: Sharing,
    pub seller: Seller,
}

impl SettingsView {
    /// Nút chưa đặt gì cũng có một phiên bản, để hai người đặt lần đầu không ghi đè nhau.
    pub(crate) fn version(&self) -> Timestamp {
        self.own.as_ref().map_or(Timestamp::UNIX_EPOCH, |row| row.updated_at)
    }
}

/// Phần của các nút `chain`, từ gần tới xa.
async fn near<D: Queries>(db: &D, chain: &[Uuid]) -> Result<Vec<Settings>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<Settings>().filter(Settings::ORG_ID.is_in(chain.iter().copied()));
    let mut rows = find.all().await?;
    let distance = |row: &Settings| chain.iter().position(|org| *org == row.org_id);
    let copied = |row: &Settings| row.home_id != row.org_id;
    // ID ở cuối để hai dòng giống nhau mọi mặt vẫn luôn một thứ tự.
    rows.sort_by_key(|row| {
        (distance(row), copied(row), Reverse(row.level), Reverse(row.updated_at), row.id)
    });
    Ok(rows)
}

/// Phần nút `org` đang đặt, gộp mọi dòng của nó.
fn own_of(near: &[Settings], org: Uuid) -> Option<Settings> {
    let own: Vec<Settings> = near.iter().filter(|row| row.org_id == org).cloned().collect();
    let first = own.first()?.clone();
    let seller = seller_in(&own);
    Some(Settings {
        max_percent: own.iter().find_map(|row| row.max_percent),
        max_codes: own.iter().find_map(|row| row.max_codes),
        seller_name: seller.name,
        seller_address: seller.address,
        seller_phone: seller.phone,
        area: seller.area,
        updated_at: own.iter().map(|row| row.updated_at).max().unwrap_or(first.updated_at),
        ..first
    })
}

fn sharing_in(near: &[Settings]) -> Sharing {
    let codes = near.iter().find_map(|row| row.max_codes).unwrap_or(MAX_CODES);
    Sharing {
        max_percent: near.iter().find_map(|row| row.max_percent),
        max_codes: usize::try_from(codes).unwrap_or(0),
    }
}

fn seller_in(near: &[Settings]) -> Seller {
    Seller {
        name: near.iter().find_map(|row| row.seller_name.clone()),
        address: near.iter().find_map(|row| row.seller_address.clone()),
        phone: near.iter().find_map(|row| row.seller_phone.clone()),
        area: near.iter().find_map(|row| row.area.clone()),
    }
}

pub(crate) async fn sharing<D: Queries>(db: &D, chain: &[Uuid]) -> Result<Sharing, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    Ok(sharing_in(&near(db, chain).await?))
}

pub(crate) async fn seller<D: Queries>(db: &D, chain: &[Uuid]) -> Result<Seller, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    Ok(seller_in(&near(db, chain).await?))
}

/// Thương nhân thực hiện ở từng nút của `orgs`.
pub(crate) async fn sellers<D: Queries + Executor>(
    db: &D,
    tenant: &TenantContext,
    orgs: impl IntoIterator<Item = Uuid>,
) -> Result<BTreeMap<Uuid, Seller>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = BTreeMap::new();
    for org in orgs.into_iter().collect::<BTreeSet<Uuid>>() {
        found.insert(org, seller(db, &scope::chain(db, tenant, org).await?).await?);
    }
    Ok(found)
}

/// (phần đã kiểm, phần vạn).
fn check(input: SettingsInput) -> Result<(SettingsInput, Option<i32>), Error> {
    let mut problems = Vec::new();
    let found = &mut problems;
    let percent = input.max_percent.as_deref();
    let percent = percent.and_then(|raw| text::percent("max_percent", raw, found));
    if let Some(codes) = input.max_codes {
        text::range("max_codes", codes.into(), 0, CODES_MAX, found);
    }
    let of = &input.seller;
    let seller = Seller {
        name: text::optional("seller_name", of.name.as_deref(), 200, found),
        address: text::optional("seller_address", of.address.as_deref(), 300, found),
        phone: text::optional("seller_phone", of.phone.as_deref(), 32, found),
        area: text::optional("area", of.area.as_deref(), 200, found),
    };
    text::finish(problems)?;
    Ok((SettingsInput { seller, ..input }, percent))
}

impl PromotionService {
    async fn settings_in<D: Queries + Executor>(
        &self,
        db: &D,
        tenant: &TenantContext,
        org: Uuid,
    ) -> Result<SettingsView, Error>
    where
        Tenant: AcceptedBy<D::Access>,
    {
        let near = near(db, &scope::chain(db, tenant, org).await?).await?;
        let own = own_of(&near, org);
        Ok(SettingsView { org_id: org, own, sharing: sharing_in(&near), seller: seller_in(&near) })
    }

    pub(crate) async fn settings_of(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
    ) -> Result<SettingsView, Error> {
        let read = tenant.db().read_latest();
        principal.require_at(&read, &PROMOTIONS_READ, scope::target(org)).await?;
        self.settings_in(&read, tenant, org).await
    }

    /// Thay trọn phần nút `org` đặt.
    pub(crate) async fn save_settings(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        org: Uuid,
        input: SettingsInput,
        expected: Option<Timestamp>,
    ) -> Result<SettingsView, Error> {
        let (input, percent) = &check(input)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            principal
                .require_write_at(&transaction, &PROMOTIONS_MANAGE, scope::target(org))
                .await?;
            OrgTree::ensure_exists(&transaction, tenant.id(), OrgId::from_uuid(org)).await?;
            // Lần đặt đầu tiên chưa có dòng nào để khoá.
            transaction.lock_key(&format!("promotions.settings:{org}")).await?;
            let find = transaction.find::<Settings>().filter(Settings::ORG_ID.eq(org));
            let rows = find.for_update().all().await?;
            let newest = rows.iter().map(|row| row.updated_at).max();
            let current = newest.unwrap_or(Timestamp::UNIX_EPOCH);
            let chain = scope::chain(&transaction, tenant, org).await?;
            unchanged(expected, current)?;
            let after = Settings {
                // Dòng của chính nút thì giữ ID, để gộp về không thành hai dòng. Chỉ có bản chép thì ID mới: mang ID của nút trên cũ thì lúc gộp về nó bị coi là chính dòng đó và mất.
                id: rows
                    .iter()
                    .find(|row| row.home_id == org)
                    .map_or_else(Uuid::now_v7, |row| row.id),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                home_id: org,
                level: i32::try_from(chain.len()).unwrap_or(i32::MAX),
                max_percent: *percent,
                max_codes: input.max_codes,
                seller_name: input.seller.name.clone(),
                seller_address: input.seller.address.clone(),
                seller_phone: input.seller.phone.clone(),
                area: input.seller.area.clone(),
                updated_at: next_version(current),
            };
            transaction.delete::<Settings>().filter(Settings::ORG_ID.eq(org)).exec().await?;
            transaction.insert(after.clone()).exec().await?;
            let event = SettingsChanged {
                org_id: org,
                max_percent: after.max_percent.map(text::percent_text),
                max_codes: after.max_codes,
            };
            let subject = Some(format!("promotions.settings:{org}"));
            let actor = Actor::from(principal);
            self.outbox.record(&transaction, tenant, actor, subject, &event).await?;
            let view = self.settings_in(&transaction, tenant, org).await?;
            transaction.commit().await?;
            Ok(view)
        };
        tenant.db().write_with_retry(work).await
    }
}
