//! Các tiền tố địa chỉ từng dùng (`catalog_prefix`), để đổi tiền tố thì địa chỉ cũ TỰ chuyển hướng: cùng cách với
//! `content/src/prefix_history.rs`. Một dòng đủ cho mọi địa chỉ dưới một tiền tố; `resolve` thử chúng sau cùng nên không che gì, và
//! không bao giờ xoá.
//!
//! Tiền tố phải được ghi TRƯỚC khi đổi, vì có chỗ đổi không có event nào (cấu hình của chương trình, trang của `content` chiếm chỗ): ghi mỗi khi
//! một trang mới hiện ra (mở bán, tạo hay sửa danh mục, thương hiệu) và khi một cài đặt vừa đổi.

use std::sync::{Arc, Weak};

use autoxide_kernel::db::{Queries as _, Record, TenantKey, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, Event as _, EventHandler};
use autoxide_kernel::tenancy::{OrgId, OrgTree, SettingChanged, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use content::api::{AddressOwner, Content, OwnedPrefix, PageAt, SiteAddresses, Website};
use uuid::Uuid;

use crate::addresses::{self, Layers, Page, Settled};
use crate::collections;
use crate::config::Shops;
use crate::events::{
    BrandCreated, BrandUpdated, CategoryCreated, CategoryUpdated, ProductStatusChanged,
};
use crate::scope;

/// Event của core: một cài đặt của khách vừa được đặt hay bỏ.
const SETTING_CHANGED: &str = SettingChanged::NAME;

/// Cài đặt của `content` làm đổi tiền tố đang hiệu lực ở đây: tiền tố tạm (`-2`) cũng phải vào sổ.
const NEIGHBOUR_SETTINGS: [&str; 5] = [
    "content.sites",
    "content.post_prefix",
    "content.category_prefix",
    "content.tag_prefix",
    "content.locales",
];

pub(crate) const WATCHED: [&str; 8] = [
    SETTING_CHANGED,
    ProductStatusChanged::NAME,
    CategoryCreated::NAME,
    CategoryUpdated::NAME,
    BrandCreated::NAME,
    BrandUpdated::NAME,
    collections::SHOWN[0],
    collections::SHOWN[1],
];

/// Số tiền tố cũ đọc tối đa mỗi lần tra (mới trước).
const READ_MAX: u64 = 200;

/// Một tiền tố website của nút `org_id` đã (hay đang) dùng cho một loại trang.
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "catalog_prefix", scope = tenant)]
pub(crate) struct UsedPrefix {
    #[record(primary_key)]
    pub id: Uuid,
    pub tenant_id: TenantKey,
    pub org_id: Uuid,
    pub kind: String,
    pub prefix: String,
    pub created_at: Timestamp,
}

/// Bộ tiền tố đang hiệu lực ở website thấy các nút `units` (`None`: cả khách). Một câu truy vấn: trang nào của `content` đang đăng ở một
/// tiền tố. Request cho cả khách xét trang của mọi chi nhánh, vì `content` cũng hiện hết chúng ở đó.
pub(crate) async fn settled(
    content: &dyn Content,
    tenant: &TenantContext,
    layers: &Layers,
    units: Option<&[Uuid]>,
    addresses: &SiteAddresses,
) -> Result<Settled, Error> {
    let pages = content.pages_at(tenant, &layers.paths(), None).await?.into_iter();
    let pages = pages
        .filter(|page| units.is_none_or(|units| units.contains(&page.org_id)))
        .map(|page| page.path);
    Ok(layers.settle(addresses, &pages.collect::<Vec<_>>()))
}

/// Các website của khách kèm tiền tố đang hiệu lực, cái chung của khách trước. Đọc cài đặt: gọi ngoài transaction. Một câu cho mọi
/// website, cộng một lần tra cây tổ chức cho mỗi website chỉ khi có trang nằm ở một tiền tố.
pub(crate) async fn websites(
    shops: &Shops,
    content: &dyn Content,
    tenant: &TenantContext,
) -> Result<Vec<(Website, Settled)>, Error> {
    let mut sites = Vec::new();
    for site in content.websites(tenant).await? {
        let layers = shops.layers(tenant, site.key.as_deref()).await?;
        sites.push((site, layers));
    }
    let mut paths: Vec<String> = sites.iter().flat_map(|(_, layers)| layers.paths()).collect();
    paths.sort_unstable();
    paths.dedup();
    let pages = content.pages_at(tenant, &paths, None).await?;
    let mut found = Vec::new();
    for (site, layers) in sites {
        let here = on_site(tenant, &site, &pages).await?;
        let settled = layers.settle(&site.addresses, &here);
        found.push((site, settled));
    }
    Ok(found)
}

/// Địa chỉ của các trang trong `pages` mà website `site` thấy.
pub(super) async fn on_site(
    tenant: &TenantContext,
    site: &Website,
    pages: &[PageAt],
) -> Result<Vec<String>, Error> {
    if pages.is_empty() || site.key.is_none() {
        return Ok(pages.iter().map(|page| page.path.clone()).collect());
    }
    let units = scope::chain(&tenant.db().read(), tenant, site.org_id).await?;
    let here = pages.iter().filter(|page| units.contains(&page.org_id));
    Ok(here.map(|page| page.path.clone()).collect())
}

/// Báo cho `content` các tiền tố đang dùng, để trang và tiền tố của nó tránh ra (`content::api::AddressOwner`).
pub(crate) struct Kept {
    pub shops: Shops,
    /// `Weak`: `content` giữ `Kept` này, giữ ngược lại bằng `Arc` thì hai bên không bao giờ được giải phóng.
    pub content: Weak<dyn Content>,
}

#[autoxide_kernel::async_trait]
impl AddressOwner for Kept {
    fn module(&self) -> &'static str {
        "catalog"
    }

    async fn prefixes(&self, tenant: &TenantContext) -> Result<Vec<OwnedPrefix>, Error> {
        let Some(content) = self.content.upgrade() else { return Ok(Vec::new()) };
        let websites = websites(&self.shops, content.as_ref(), tenant).await?;
        let owned = websites.into_iter().flat_map(|(site, settled)| {
            settled
                .prefixes
                .all()
                .map(|prefix| OwnedPrefix { site: site.key.clone(), prefix: prefix.to_owned() })
        });
        Ok(owned.collect())
    }

    async fn locales(&self, tenant: &TenantContext) -> Result<Vec<String>, Error> {
        Ok(self.shops.of(tenant).await?.locales)
    }
}

/// Các tiền tố đã dùng ở `units`, mới trước.
pub(crate) async fn of_units(
    read: &TenantRead<'_>,
    units: Vec<Uuid>,
) -> Result<Vec<UsedPrefix>, Error> {
    let find = read.find::<UsedPrefix>().filter(UsedPrefix::ORG_ID.is_in(units));
    find.order_desc(UsedPrefix::ID).limit(READ_MAX).all().await
}

pub(crate) struct PrefixHistory {
    pub shops: Shops,
    pub content: Arc<dyn Content>,
}

impl PrefixHistory {
    /// Ghi các tiền tố đang dùng chưa có trong sổ.
    pub(crate) async fn remember(&self, tenant: &TenantContext) -> Result<(), Error> {
        let root = root_of(tenant.id()).as_uuid();
        let websites = websites(&self.shops, self.content.as_ref(), tenant).await?;
        let Some((_, base)) = websites.first() else { return Ok(()) };
        let mut used: Vec<(Uuid, Page, String)> = Vec::new();
        for (site, settled) in &websites {
            let org = if site.key.is_none() { root } else { site.org_id };
            for page in Page::ALL {
                let prefix = settled.prefixes.of(page);
                // Theo tiền tố của khách thì dòng ở nút gốc đã đủ: website thấy nút gốc.
                if site.key.is_some() && prefix == base.prefixes.of(page) {
                    continue;
                }
                used.push((org, page, prefix.to_owned()));
            }
            // Cả tiền tố đã đặt mà đang phải nhường: website chỉ nhận theo tên miền không có ở đây, và có thể đang dùng đúng nó.
            for page in Page::ALL {
                let wanted = settled.wanted.of(page);
                if site.key.is_none() && wanted != settled.prefixes.of(page) {
                    used.push((org, page, wanted.to_owned()));
                }
            }
        }
        used.sort();
        used.dedup();
        let read = tenant.db().read_latest();
        let units: Vec<Uuid> = used.iter().map(|(org, ..)| *org).collect();
        let known = read.find::<UsedPrefix>().filter(UsedPrefix::ORG_ID.is_in(units)).all().await?;
        used.retain(|(org, page, prefix)| {
            !known.iter().any(|row| {
                (row.org_id, row.kind.as_str(), &row.prefix) == (*org, page.as_str(), prefix)
            })
        });
        if used.is_empty() {
            return Ok(());
        }
        let transaction = tenant.db().begin_write().await?;
        for (org, page, prefix) in used {
            // Cài đặt còn nêu nút đã tách sang khách khác hay đã xoá: dòng ghi cho nút ấy sẽ chặn việc gộp về.
            if org != root
                && !OrgTree::contains(&transaction, tenant.id(), OrgId::from_uuid(org)).await?
            {
                continue;
            }
            let row = UsedPrefix {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                kind: page.as_str().to_owned(),
                prefix,
                created_at: Timestamp::now(),
            };
            let key = [
                UsedPrefix::TENANT_ID.key(),
                UsedPrefix::ORG_ID.key(),
                UsedPrefix::KIND.key(),
                UsedPrefix::PREFIX.key(),
            ];
            transaction.insert(row).on_conflict_do_nothing(key).exec().await?;
        }
        transaction.commit().await
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for PrefixHistory {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.name == SETTING_CHANGED {
            let changed: SettingChanged =
                serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
            let name = changed.name.as_str();
            // Của `content`: website mới hay nút của nó đổi, và mọi thứ có thể chiếm chỗ của một tiền tố ở đây.
            let ours = addresses::tenant_settings().iter().any(|own| own.name() == name);
            if !ours && !NEIGHBOUR_SETTINGS.contains(&name) {
                return Ok(());
            }
        }
        self.remember(&event.tenant).await
    }
}
