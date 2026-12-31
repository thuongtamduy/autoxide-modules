//! Bộ sưu tập trên website.
//!
//! Sản phẩm của một bộ đọc bằng chính danh sách công khai (`public_list.rs`): cùng luật "đang bán", cùng bộ lọc giá và thuộc tính, cùng thứ tự
//! mới nhất hay theo giá. Riêng thứ tự người bán tự xếp của bộ chọn tay là của bộ, đọc ở đây.

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Tenant, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageQuery, PageRequest, Pagination};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use super::entity::{Collection, CollectionProduct, CollectionText};
use super::rules::{Rules, Wanted};
use super::service::texts_of;
use crate::addresses::{self, Place};
use crate::attributes::filter::TIME_LIMIT;
use crate::entity::Product;
use crate::price_spans::Shown;
use crate::public::{Listing, PublicFilter, PublicService, View};
use crate::public_list::{Asked, Deadline, Narrow, Sort};

/// Một bộ đang hiện, trong ngôn ngữ hỏi.
#[derive(Debug, Clone)]
pub(crate) struct PublicCollection {
    pub row: Collection,
    pub text: CollectionText,
    /// Các ngôn ngữ khác có trang này: (ngôn ngữ, địa chỉ). Danh sách thì để trống.
    pub translations: Vec<(String, Place)>,
}

/// Bộ đang hiện lúc `now`: không ẩn, trong khung giờ, của nút website thấy. Chưa xét ngôn ngữ.
pub(crate) fn live(view: &View, now: Timestamp) -> Cond<Collection> {
    let started = Cond::any()
        .with(Collection::STARTS_AT.is_null())
        .with(Collection::STARTS_AT.lte(Some(now)));
    let not_over =
        Cond::any().with(Collection::ENDS_AT.is_null()).with(Collection::ENDS_AT.gt(Some(now)));
    of_view(view).with(started).with(not_over)
}

fn of_view(view: &View) -> Cond<Collection> {
    let mut shown = Cond::all().with(Collection::VISIBLE.eq(true));
    if let Some(units) = &view.units {
        shown = shown.with(Collection::ORG_ID.is_in(units.clone()));
    }
    shown
}

/// Có chữ ở ngôn ngữ đang hỏi.
fn in_locale(read: &TenantRead<'_>, view: &View) -> Cond<Collection> {
    let named = read.sub(CollectionText::ID).filter(CollectionText::LOCALE.eq(view.locale.clone()));
    Collection::ID.exists_in(named, CollectionText::COLLECTION_ID)
}

/// Bộ `id` khi website này đang hiện nó ở ngôn ngữ này.
pub(crate) async fn shown(
    read: &TenantRead<'_>,
    view: &View,
    id: Uuid,
) -> Result<Option<PublicCollection>, Error> {
    let find = read.find::<Collection>().filter(live(view, Timestamp::now()));
    let Some(row) = find.filter(Collection::ID.eq(id)).one().await? else { return Ok(None) };
    let texts = texts_of(read, [id]).await?.remove(&id).unwrap_or_default();
    let others = texts
        .iter()
        .filter(|text| text.locale != view.locale && view.locales.contains(&text.locale));
    let others = others.map(|text| {
        let place = view.place(addresses::Page::Collection, &text.slug, &text.locale);
        (text.locale.clone(), place)
    });
    let translations = others.collect();
    let text = texts.into_iter().find(|text| text.locale == view.locale);
    Ok(text.map(|text| PublicCollection { row, text, translations }))
}

/// Các bộ đang hiện trong `ids`, với chữ ở ngôn ngữ đang hỏi. Hai câu truy vấn.
pub(crate) async fn live_among<D: Queries + Sync>(
    read: &D,
    view: &View,
    ids: impl IntoIterator<Item = Uuid>,
) -> Result<Vec<(Collection, CollectionText)>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = read.find::<Collection>().filter(live(view, Timestamp::now()));
    let rows = find.filter(Collection::ID.is_in(ids)).all().await?;
    let mut texts = texts_of(read, rows.iter().map(|row| row.id)).await?;
    let named = rows.into_iter().filter_map(|row| {
        let text = texts.remove(&row.id)?.into_iter().find(|text| text.locale == view.locale)?;
        Some((row, text))
    });
    Ok(named.collect())
}

/// ID của bộ có slug `slug` ở ngôn ngữ đang hỏi, đang hiện hay không.
pub(crate) async fn named(
    read: &TenantRead<'_>,
    view: &View,
    slug: &str,
) -> Result<Option<Uuid>, Error> {
    let find = read
        .find::<CollectionText>()
        .filter(CollectionText::LOCALE.eq(view.locale.clone()))
        .filter(CollectionText::SLUG.eq(slug.to_owned()));
    let found = find.select((CollectionText::COLLECTION_ID,)).all().await?;
    Ok(found.into_iter().next().map(|(id,)| id))
}

impl PublicService {
    /// Một trang bộ đang hiện, theo thứ tự hiển thị, và lúc danh sách này đổi vì tới giờ của một bộ.
    pub(crate) async fn collections(
        &self,
        tenant: &TenantContext,
        view: &View,
        page: &PageRequest,
    ) -> Result<(Page<PublicCollection>, Option<Timestamp>), Error> {
        let read = tenant.db().read();
        let now = Timestamp::now();
        let find = read.find::<Collection>().filter(live(view, now));
        let find = find.filter(in_locale(&read, view));
        let order = |row: &Collection| row.sort_order;
        let page = find.page_by(Collection::SORT_ORDER, order, Collection::ID, page).await?;
        let mut texts = texts_of(&read, page.data.iter().map(|row| row.id)).await?;
        let data = page.data.into_iter().filter_map(|row| {
            let mut own = texts.remove(&row.id)?.into_iter();
            let text = own.find(|text| text.locale == view.locale)?;
            Some(PublicCollection { row, text, translations: Vec::new() })
        });
        let page = Page { data: data.collect(), pagination: page.pagination };
        // Bộ sắp hiện gần nhất, có chữ ở ngôn ngữ này.
        let next = read.find::<Collection>().filter(of_view(view)).filter(in_locale(&read, view));
        let next = next.filter(Collection::STARTS_AT.gt(Some(now)));
        let next = next.order_asc(Collection::STARTS_AT).limit(1).all().await?;
        let ends = page.data.iter().filter_map(|one| one.row.ends_at);
        let next_change = ends.chain(next.into_iter().filter_map(|row| row.starts_at)).min();
        Ok((page, next_change))
    }

    pub(crate) async fn collection(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
    ) -> Result<PublicCollection, Error> {
        let read = tenant.db().read();
        found(&read, view, slug).await
    }

    /// Một trang sản phẩm đang bán của bộ ở `slug`, và lúc câu trả lời có thể đổi. `sort` vắng: thứ tự người bán xếp ở bộ chọn tay, mới nhất ở
    /// bộ theo điều kiện.
    pub(crate) async fn collection_products(
        &self,
        tenant: &TenantContext,
        view: &View,
        slug: &str,
        sort: Option<Sort>,
        page: PageQuery,
    ) -> Result<(Listing, Pagination, Option<Timestamp>), Error> {
        let read = tenant.db().read();
        let deadline = Deadline::new(TIME_LIMIT);
        let collection = found(&read, view, slug).await?.row;
        let (listing, pagination) = match (collection.rules.as_deref(), sort) {
            (None, None) => {
                let page = PageRequest::try_from(page)?;
                self.arranged(&read, view, collection.id, &page, deadline).await?
            }
            (rules, sort) => {
                let asked = Asked::new(sort.unwrap_or(Sort::Newest), page)?;
                let shown = Shown { read: &read, view, at: Timestamp::now() };
                let wanted = match rules {
                    Some(rules) => {
                        Rules::read(rules)?.wanted(&read, view, shown.at, deadline).await?
                    }
                    None => {
                        let chosen = read
                            .sub(CollectionProduct::PRODUCT_ID)
                            .filter(CollectionProduct::COLLECTION_ID.eq(collection.id));
                        Some(Wanted::among(Product::ID.in_sub(chosen)))
                    }
                };
                match wanted {
                    Some(Wanted { products: within, prices, picked }) => {
                        let filter = PublicFilter { prices, ..Default::default() };
                        let narrow = Narrow {
                            shown,
                            filter: &filter,
                            picked,
                            within,
                            matching: Cond::all(),
                            stock: None,
                            deadline,
                        };
                        self.page_in(&narrow, &asked).await?
                    }
                    None => (Listing::default(), asked.nothing()),
                }
            }
        };
        let next_change = listing.prices.next_change.into_iter().chain(collection.ends_at).min();
        Ok((listing, pagination, next_change))
    }

    /// Theo thứ tự người bán xếp.
    async fn arranged(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        collection: Uuid,
        page: &PageRequest,
        deadline: Deadline,
    ) -> Result<(Listing, Pagination), Error> {
        let selling = read.sub(Product::ID).filter(view.on_sale(read, &[]));
        let find = read
            .find::<CollectionProduct>()
            .filter(CollectionProduct::COLLECTION_ID.eq(collection))
            .filter(CollectionProduct::PRODUCT_ID.exists_in(selling, Product::ID))
            .within(deadline.left());
        let order = |row: &CollectionProduct| row.priority;
        let page = find.page_by(CollectionProduct::PRIORITY, order, CollectionProduct::ID, page);
        let page = page.await?;
        let ids: Vec<Uuid> = page.data.iter().map(|row| row.product_id).collect();
        let mut rows = if ids.is_empty() {
            Vec::new()
        } else {
            read.find::<Product>().filter(Product::ID.is_in(ids.clone())).all().await?
        };
        rows.sort_by_key(|row| ids.iter().position(|id| *id == row.id));
        Ok((self.listing(read, view, rows).await?, page.pagination))
    }
}

async fn found(read: &TenantRead<'_>, view: &View, slug: &str) -> Result<PublicCollection, Error> {
    let found = match named(read, view, slug).await? {
        Some(id) => shown(read, view, id).await?,
        None => None,
    };
    found.ok_or_else(|| not_found(slug))
}

pub(crate) fn not_found(slug: &str) -> Error {
    Error::not_found(
        "catalog.public_collection_not_found",
        "This website shows no collection with the slug `{slug}` in this language now.",
    )
    .with_param("slug", slug)
}
