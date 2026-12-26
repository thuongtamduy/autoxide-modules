//! Đọc bản đã đăng: danh sách, một bản, và "lúc đó người mua thấy gì" kèm giá lúc đó. Cần `catalog.read` ở nút của sản phẩm hay danh mục; phần
//! giấy tờ (số, nơi cấp, người đứng tên) cần thêm `catalog.documents.read`, như khi đọc chính giấy tờ đó.
//!
//! Đọc được cả khi thứ đó đang bị ẩn vì lý do pháp lý: người quản trị cần đối chiếu. Không endpoint công khai nào trả bản cũ.

use std::collections::{BTreeSet, HashMap};

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Cond, Queries as _, TenantLatest};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{DocumentHolder, Version, VersionLine};
use super::snapshot::{CategoryVersionContent, ProductVersionContent, ProductVersionLabel};
use crate::config::Shops;
use crate::entity::{Category, Price, Product};
use crate::options::from_json;
use crate::permissions::CATALOG_DOCUMENTS_READ;
use crate::price_plans::entity::{LIST, PriceHistory};
use crate::price_plans::priority::Decision;
use crate::price_plans::resolve::{Listed, Place, prices_at};
use crate::restrictions::entity::{Restriction, TargetKind};
use crate::rules::applied::day_of;
use crate::rules::display::undisplayed_on;
use crate::{categories, products, scope};

/// Một bản, đã đọc JSON.
#[derive(Debug, Clone)]
pub(crate) struct VersionFull {
    pub line: VersionLine,
    pub label: ProductVersionLabel,
    /// Phần của sản phẩm hay của danh mục; cả hai `None`: đã hết hạn giữ.
    pub product: Option<ProductVersionContent>,
    pub category: Option<CategoryVersionContent>,
    /// Tên người đứng tên các giấy tờ trong `label`, theo `holder_id`; tên đã xoá thì không có.
    pub holders: HashMap<Uuid, String>,
    /// Người gọi không được xem giấy tờ: `label.documents` đã bỏ trống.
    pub documents_hidden: bool,
}

/// Trang của một thứ lúc `at`.
#[derive(Debug)]
pub(crate) struct Moment {
    /// `None`: lúc đó chưa công khai, hay đã quá hạn giữ.
    pub version: Option<VersionFull>,
    /// Giá người mua trả lúc đó tại `org_id`, theo biến thể.
    pub prices: Vec<(Uuid, Decision)>,
    pub currency: Currency,
    pub org_id: Uuid,
    /// Lúc đó nó đang bị ẩn vì lý do pháp lý ở nơi đó (sổ giữ 24 tháng sau khi gỡ ẩn), hay luật cấm trưng bày nó.
    pub restricted: bool,
}

pub(crate) struct VersionService {
    pub(super) shops: Shops,
    pub(super) outbox: Outbox,
}

/// Nút của thứ `kind` / `id`, khi người gọi đọc được nó. Danh mục đã xoá thì lấy ở chính các bản của nó.
async fn readable(
    read: &TenantLatest<'_>,
    principal: &Principal,
    kind: TargetKind,
    id: Uuid,
) -> Result<Uuid, Error> {
    let hidden = || match kind {
        TargetKind::Product => products::not_found(id),
        TargetKind::Category => categories::not_found(id),
    };
    let org = match kind {
        TargetKind::Product => {
            let find = read.find::<Product>().filter(Product::ID.eq(id));
            find.select((Product::ORG_ID,)).all().await?.pop()
        }
        TargetKind::Category => {
            let find = read.find::<Category>().filter(Category::ID.eq(id));
            match find.select((Category::ORG_ID,)).all().await?.pop() {
                Some(found) => Some(found),
                None => {
                    let find = read.find::<Version>().filter(Version::TARGET_ID.eq(id));
                    let find = find.filter(Version::TARGET_KIND.eq(kind.as_str().to_owned()));
                    let find = find.order_desc(Version::SHOWN_FROM).limit(1);
                    find.select((Version::ORG_ID,)).all().await?.pop()
                }
            }
        }
    };
    let (org,) = org.ok_or_else(hidden)?;
    scope::read(principal, read, org, hidden).await?;
    Ok(org)
}

impl VersionService {
    /// Các bản của `kind` / `id`, mới nhất trước.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (kind, id): (TargetKind, Uuid),
        page: &PageRequest,
    ) -> Result<Page<VersionLine>, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, kind, id).await?;
        let find = read.find::<VersionLine>().filter(VersionLine::TARGET_ID.eq(id));
        let find = find.filter(VersionLine::TARGET_KIND.eq(kind.as_str().to_owned()));
        find.page_by(VersionLine::SHOWN_FROM, |row| row.shown_from, VersionLine::ID, page).await
    }

    /// Bản `version` của `kind` / `id`.
    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (kind, id): (TargetKind, Uuid),
        version: Uuid,
    ) -> Result<VersionFull, Error> {
        let read = tenant.db().read_latest();
        readable(&read, principal, kind, id).await?;
        let find = read.find::<Version>().filter(Version::ID.eq(version));
        let find = find.filter(Version::TARGET_ID.eq(id));
        let found = find.filter(Version::TARGET_KIND.eq(kind.as_str().to_owned())).one().await?;
        let found = found.ok_or_else(|| version_not_found(version))?;
        self.open(&read, principal, found).await
    }

    /// Lúc `at` người mua thấy gì ở nơi `org` (bỏ trống: nút của chính nó). Sản phẩm thì kèm giá lúc đó, đọc từ sổ lịch sử giá.
    pub(crate) async fn at(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        (kind, id): (TargetKind, Uuid),
        at: Timestamp,
        org: Option<Uuid>,
    ) -> Result<Moment, Error> {
        let shop = self.shops.of(tenant).await?;
        let currency = shop.currency;
        let read = tenant.db().read_latest();
        let own = readable(&read, principal, kind, id).await?;
        let org_id = org.unwrap_or(own);
        let chain = scope::chain(&read, tenant, org_id).await?;
        if org_id != own {
            let hidden = || match kind {
                TargetKind::Product => products::not_found(id),
                TargetKind::Category => categories::not_found(id),
            };
            scope::read(principal, &read, org_id, hidden).await?;
            if !chain.contains(&own) {
                return Err(hidden());
            }
        }
        let find = read.find::<Version>().filter(Version::TARGET_ID.eq(id));
        let find = find.filter(Version::TARGET_KIND.eq(kind.as_str().to_owned()));
        // Danh mục từng tách rồi gộp về có bản của hai bên, mỗi bên một nút: chỉ bản mà website ở `org_id` thấy.
        let find = find.filter(Version::ORG_ID.is_in(chain.iter().copied()));
        let find = find.filter(Version::SHOWN_FROM.lte(at)).filter(
            Cond::any().with(Version::SHOWN_TO.is_null()).with(Version::SHOWN_TO.gt(Some(at))),
        );
        // Mỗi nút nhiều nhất một bản ở một lúc. Hai bản cùng lúc thì nhánh đang ở riêng: website của nó hiện bản của nó, tức nút gần nhất.
        let found = find.all().await?;
        let nearest = |row: &Version| chain.iter().position(|unit| *unit == row.org_id);
        let found = found.into_iter().min_by_key(nearest);
        let version = match found {
            Some(found) => Some(self.open(&read, principal, found).await?),
            None => None,
        };
        let prices = match (kind, &version) {
            (TargetKind::Product, Some(version)) => {
                let place = Place::Unit(chain.clone());
                let mut prices = prices(&read, (id, own), place, currency, at).await?;
                // Sổ giá ghi cả biến thể đang tắt; người mua chỉ thấy thứ có trong bản. Phần nội dung đã hết hạn giữ thì không biết: trả đủ.
                if let Some(product) = &version.product {
                    prices.retain(|(id, _)| product.variants.iter().any(|one| one.id == *id));
                }
                prices
            }
            _ => Vec::new(),
        };
        let find = read.find::<Restriction>().filter(Restriction::TARGET_ID.eq(id));
        let orders = find.filter(Restriction::CREATED_AT.lte(at)).all().await?;
        let by_order = orders.iter().any(|one| {
            (one.whole || chain.contains(&one.org_id)) && one.lifted_at.is_none_or(|end| at < end)
        });
        // Gói luật không cho trưng bày từ một ngày: trang trả 451 mà không có lệnh ẩn nào.
        let restricted = by_order || {
            let banned = undisplayed_on(&read, tenant, &shop, Some(&chain), day_of(at)).await?;
            banned.categories.contains(&id) || !banned.among(&read, [id]).await?.is_empty()
        };
        Ok(Moment { version, prices, currency, org_id, restricted })
    }

    async fn open(
        &self,
        read: &TenantLatest<'_>,
        principal: &Principal,
        row: Version,
    ) -> Result<VersionFull, Error> {
        let product = row.target_kind == TargetKind::Product.as_str();
        // Danh mục không có dữ liệu nhãn.
        let mut label = ProductVersionLabel::default();
        if product {
            label = from_json(&row.label)?;
        }
        let content = row.content.as_deref();
        let mut holders = HashMap::new();
        let org = scope::target(row.org_id);
        let may = principal.require_at(read, &CATALOG_DOCUMENTS_READ, org).await.is_ok();
        let documents_hidden = !may && !label.documents.is_empty();
        if documents_hidden {
            label.documents.clear();
        }
        let ids: BTreeSet<Uuid> = label.documents.iter().filter_map(|one| one.holder_id).collect();
        if !ids.is_empty() {
            let find = read.find::<DocumentHolder>().filter(DocumentHolder::ID.is_in(ids));
            let rows = find.filter(DocumentHolder::ERASED_AT.is_null()).all().await?;
            holders.extend(rows.into_iter().map(|row| (row.id, row.name)));
        }
        Ok(VersionFull {
            product: content.filter(|_| product).map(from_json).transpose()?,
            category: content.filter(|_| !product).map(from_json).transpose()?,
            label,
            holders,
            documents_hidden,
            line: VersionLine {
                id: row.id,
                tenant_id: row.tenant_id,
                org_id: row.org_id,
                target_kind: row.target_kind,
                target_id: row.target_id,
                shown_from: row.shown_from,
                shown_to: row.shown_to,
            },
        })
    }
}

/// Giá người mua trả lúc `at` cho các biến thể của sản phẩm: giá niêm yết lúc đó dựng lại từ sổ chỉ thêm, giá đặt riêng còn nguyên trong bảng
/// của chúng, và cùng hàm quyết giá với website.
async fn prices(
    read: &TenantLatest<'_>,
    (product_id, product_org): (Uuid, Uuid),
    place: Place,
    currency: Currency,
    at: Timestamp,
) -> Result<Vec<(Uuid, Decision)>, Error> {
    let find = read
        .find::<PriceHistory>()
        .filter(PriceHistory::PRODUCT_ID.eq(product_id))
        .filter(PriceHistory::KIND.eq(LIST.to_owned()))
        .filter(PriceHistory::CURRENCY.eq(currency.code().to_owned()))
        .filter(PriceHistory::PRICE_LIST_ID.is_null())
        .filter(PriceHistory::EFFECTIVE_AT.lte(at));
    let rows = find.order_asc(PriceHistory::EFFECTIVE_AT).order_asc(PriceHistory::ID).all().await?;
    let mut last: HashMap<Uuid, PriceHistory> = HashMap::new();
    for row in rows {
        last.insert(row.variant_id, row);
    }
    let listed = last.into_values().filter_map(|row| {
        Some(Price {
            id: row.id,
            tenant_id: row.tenant_id,
            variant_id: row.variant_id,
            currency: row.currency,
            amount_minor: row.amount_minor?,
            compare_at_minor: None,
            tax_included: row.tax_included,
            applies_from: Some(row.effective_at),
        })
    });
    let listed: Vec<Price> = listed.collect();
    let of_product: Vec<Listed<'_>> =
        listed.iter().map(|price| Listed { product_org, tax_category: None, price }).collect();
    let found = prices_at(read, &place, currency, None, &of_product, at).await?;
    let mut prices: Vec<(Uuid, Decision)> = listed
        .iter()
        .filter_map(|price| Some((price.variant_id, found.of(price.variant_id)?.clone())))
        .collect();
    prices.sort_by_key(|(id, _)| *id);
    Ok(prices)
}

pub(crate) fn version_not_found(id: Uuid) -> Error {
    Error::not_found("catalog.version_not_found", "There is no published version `{id}`.")
        .with_param("id", id)
}
