//! Bộ lọc của danh sách công khai: mỗi thuộc tính lọc được có những giá trị nào, mỗi giá trị bao nhiêu sản phẩm.
//!
//! Đếm như người mua thấy: số bên cạnh "Xanh" là số sản phẩm họ sẽ có khi chọn thêm nó, nên giá trị của một thuộc tính được đếm với mọi
//! điều kiện TRỪ điều kiện của chính nó.
//!
//! Có trần để chi phí không theo cỡ cửa hàng: chỉ đếm trong [`COUNTED_MAX`] sản phẩm mới nhất của danh mục / thương hiệu / ô tìm đang
//! xem (`capped` nói khi nào chạm trần). Số câu truy vấn: một câu lấy tập sản phẩm, rồi tối đa
//! bốn câu cộng một câu mỗi thuộc tính đang lọc; cả request có một hạn chung.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::db::{
    AcceptedBy, Cond, Queries, Tenant, TenantRead, count_distinct, max, min,
};
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{PublicCache, Query, Routes, Schema, State, endpoint};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::definitions::{AttributeFull, Kind};
use super::entity::{Attribute, Facet};
use super::filter::{self, Offered, Picked, TIME_LIMIT, Test};
use super::values::{Decimal, ValueFull};
use crate::entity::{Product, Variant};
use crate::options::name_in;
use crate::price_spans::Shown;
use crate::public::{PublicFilter, PublicService, View};
use crate::public_http::{PublicListQuery, PublicQuery, answer_until, public_filter, view};
use crate::public_list::{Deadline, Narrow};

/// Số sản phẩm tối đa được đếm. Đo 30.000 sản phẩm, 120.000 biến thể: `docs/DECISIONS.md`, mục `catalog`.
pub(crate) const COUNTED_MAX: usize = 5_000;
/// Số thuộc tính tối đa hiện trong bộ lọc, theo thứ tự hiển thị.
const SHOWN_MAX: usize = 30;
/// Số giá trị tối đa của một thuộc tính: nhiều hơn thì giữ các giá trị có nhiều sản phẩm nhất.
const VALUES_MAX: usize = 100;

/// Đếm theo mã thuộc tính.
#[derive(Default)]
pub(crate) struct Counts {
    total: i64,
    capped: bool,
    /// Mã → (giá trị → số sản phẩm).
    values: HashMap<String, HashMap<String, i64>>,
    /// Mã thuộc tính số → (nhỏ nhất, lớn nhất).
    ranges: HashMap<String, (Decimal, Decimal)>,
    /// Giá thấp nhất và cao nhất, không kể khoảng giá đang lọc.
    prices: Option<(i64, i64)>,
}

pub(crate) struct Filters {
    offered: Vec<Offered>,
    picked: Vec<Picked>,
    /// `None`: đếm quá giờ.
    pub(crate) counts: Option<Counts>,
    /// Lúc các con số theo giá có thể đổi.
    next_change: Option<Timestamp>,
}

impl PublicService {
    /// Bộ lọc cho danh sách `filter`, đếm trong tối đa `counted_max` sản phẩm mới nhất ([`COUNTED_MAX`]).
    pub(crate) async fn filters(
        &self,
        tenant: &TenantContext,
        view: &View,
        filter: &PublicFilter,
        counted_max: usize,
    ) -> Result<Filters, Error> {
        let deadline = Deadline::new(TIME_LIMIT);
        let read = tenant.db().read();
        let shown = Shown { read: &read, view, at: Timestamp::now() };
        let narrow = self.narrow(shown, filter, deadline).await?;
        let picked = narrow.picked.clone();
        let mut offered = filter::offered(&read, view, None, SHOWN_MAX, deadline.left()).await?;
        // Đang lọc theo thuộc tính nào thì phải hiện nó, để bỏ chọn được.
        for one in &picked {
            if !offered.iter().any(|shown| shown.code() == one.offered.code()) {
                offered.push(one.offered.clone());
            }
        }
        let counted = async {
            // Cùng thứ tự "mới nhất" với danh sách.
            let find = read.find::<Product>().filter(narrow.products(&[]));
            let find = find.order_desc(Product::FIRST_ACTIVE_AT).order_desc(Product::ID);
            let find = find.limit(counted_max as u64 + 1).within(deadline.left());
            let ids = find.select((Product::ID,)).all().await?;
            let mut ids: Vec<Uuid> = ids.into_iter().map(|(id,)| id).collect();
            let capped = ids.len() > counted_max;
            ids.truncate(counted_max);
            let total = i64::try_from(ids.len()).unwrap_or(i64::MAX);
            let mut counts = Counts { total, capped, ..Counts::default() };
            if !ids.is_empty() {
                count(&narrow, &ids, &offered, &mut counts).await?;
            }
            counts.prices = narrow.price_bounds().await?;
            Ok::<_, Error>(counts)
        };
        // Quá giờ (chọn rất rộng, cửa hàng lớn): người mua vẫn cần bộ lọc để bỏ chọn, chỉ thiếu con số.
        let counts = match counted.await {
            Ok(counts) => Some(counts),
            Err(error) if error.code() == "db.query_timeout" => {
                tracing::warn!("counting product filters ran out of time; answered without counts");
                None
            }
            Err(error) => return Err(error),
        };
        let next_change = narrow.shown.next_change().await?;
        Ok(Filters { offered, picked, counts, next_change })
    }
}

/// Biến thể bán được của các sản phẩm `ids`, đạt `picked` và khoảng giá.
fn variants<'a>(
    narrow: &Narrow<'_>,
    ids: &[Uuid],
    picked: impl IntoIterator<Item = &'a Picked>,
) -> Cond<Variant> {
    let sellable = narrow.shown.view.sellable(narrow.shown.read);
    sellable.with(Variant::PRODUCT_ID.is_in(ids.iter().copied())).with(narrow.variants(picked))
}

async fn count(
    narrow: &Narrow<'_>,
    ids: &[Uuid],
    offered: &[Offered],
    counts: &mut Counts,
) -> Result<(), Error> {
    let (read, picked, deadline) = (narrow.shown.read, &narrow.picked, narrow.deadline);
    if !picked.is_empty() {
        let find = read.find::<Variant>().filter(variants(narrow, ids, picked));
        let find = find.within(deadline.left()).select((count_distinct(Variant::PRODUCT_ID),));
        counts.total = find.all().await?.first().map_or(0, |(count,)| *count);
    }
    // Thuộc tính chưa lọc: cùng một bộ điều kiện nên đếm chung, mỗi loại một câu. Thuộc tính đang lọc: mỗi cái một câu.
    let is_picked = |code: &str| picked.iter().any(|one| one.offered.code() == code);
    let rest: Vec<&Offered> = offered.iter().filter(|one| !is_picked(one.code())).collect();
    let of = |wanted: fn(Kind) -> bool| -> Vec<&Offered> {
        rest.iter().copied().filter(|one| wanted(one.attribute.kind)).collect()
    };
    for group in [of(Kind::has_choices), of(|kind| kind == Kind::Boolean)] {
        if !group.is_empty() {
            by_value(read, &group, variants(narrow, ids, picked), counts, deadline).await?;
        }
    }
    let numbers = of(|kind| kind == Kind::Number);
    if !numbers.is_empty() {
        ranges(read, &numbers, variants(narrow, ids, picked), counts, deadline).await?;
    }
    for one in picked.iter() {
        let others = picked.iter().filter(|other| other.offered.code() != one.offered.code());
        let variants = variants(narrow, ids, others);
        let group = [&one.offered];
        match one.test {
            Test::OneOf(_) => by_value(read, &group, variants, counts, deadline).await?,
            Test::Between(..) => ranges(read, &group, variants, counts, deadline).await?,
        }
    }
    Ok(())
}

async fn by_value(
    read: &TenantRead<'_>,
    offered: &[&Offered],
    variants: Cond<Variant>,
    counts: &mut Counts,
    deadline: Deadline,
) -> Result<(), Error> {
    let variants = read.sub(Variant::ID).filter(variants);
    let find = read.find::<Facet>().filter(filter::rows_of(offered));
    let find = find.filter(Facet::VARIANT_ID.in_sub(variants)).within(deadline.left());
    let rows = find
        .select((Facet::CODE, Facet::VALUE, count_distinct(Facet::PRODUCT_ID)))
        .group_by(Facet::CODE)
        .group_by(Facet::VALUE);
    for (code, value, count) in rows.all().await? {
        counts.values.entry(code).or_default().insert(value, count);
    }
    Ok(())
}

async fn ranges(
    read: &TenantRead<'_>,
    offered: &[&Offered],
    variants: Cond<Variant>,
    counts: &mut Counts,
    deadline: Deadline,
) -> Result<(), Error> {
    let variants = read.sub(Variant::ID).filter(variants);
    let find = read.find::<Facet>().filter(filter::rows_of(offered));
    let find = find.filter(Facet::VARIANT_ID.in_sub(variants)).within(deadline.left());
    let rows = find.select((Facet::CODE, min(Facet::VALUE), max(Facet::VALUE)));
    for (code, from, to) in rows.group_by(Facet::CODE).all().await? {
        let number = |key: Option<String>| key.as_deref().and_then(Decimal::from_key);
        if let (Some(from), Some(to)) = (number(from), number(to)) {
            counts.ranges.insert(code, (from, to));
        }
    }
    Ok(())
}

// ---- trả về ------------------------------------------------------------------------------------------------------------

/// One value to filter by.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductFilterValueResponse {
    /// What to send in `attributes`.
    #[schema(example = "cast-iron")]
    code: String,
    /// Name in the language asked for; `null` for the values `true` and `false` of a yes / no attribute.
    #[schema(example = "Gang")]
    name: Option<String>,
    /// How many products the list has when this value is chosen, with the filters on the other attributes;
    /// `null` when `total` is.
    count: Option<i64>,
    /// Whether `attributes` has it now.
    selected: bool,
}

/// An attribute to filter by.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductFilterResponse {
    #[schema(example = "material")]
    code: String,
    #[schema(example = "Chất liệu")]
    name: String,
    /// `choice`, `choices`, `boolean` (values `true` and `false`) or `number`.
    #[schema(example = "choice")]
    kind: String,
    /// Unit of a number, in the language asked for; empty when it has none.
    unit: String,
    /// In display order, only those some product has (or that are chosen now), at most 100. Empty for a number.
    values: Vec<ProductFilterValueResponse>,
    /// The smallest number a product has, for the kind `number`.
    min: Option<f64>,
    /// The largest number a product has, for the kind `number`.
    max: Option<f64>,
}

/// The prices of a list.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductFilterPriceResponse {
    #[schema(example = "VND")]
    currency: String,
    /// The lowest price, in the smallest unit of the currency.
    #[schema(example = 590000)]
    min_minor: i64,
    /// The highest price.
    #[schema(example = 690000)]
    max_minor: i64,
}

/// What buyers can filter a list of products by.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ProductFiltersResponse {
    /// How many products the list has. `null`: counting took too long, so nothing here is counted; show the filters without
    /// numbers.
    total: Option<i64>,
    /// `true`: there are more than 5000 products before `attributes` is applied, and only the newest 5000 are counted. Show
    /// the numbers as "at least".
    capped: bool,
    /// From the lowest to the highest price now of the variants that have the `attributes` asked for, whatever `price_min` and
    /// `price_max` are: the two ends of a price slider. `null` when the list is empty, or when `total` is `null`.
    price: Option<ProductFilterPriceResponse>,
    /// In display order, at most 30 (and those `attributes` names).
    attributes: Vec<ProductFilterResponse>,
}

/// An attribute of a product, in the language asked for.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct PublicAttributeResponse {
    #[schema(example = "material")]
    code: String,
    #[schema(example = "Chất liệu")]
    name: String,
    /// `text`, `number`, `boolean`, `date`, `choice` or `choices`.
    #[schema(example = "choice")]
    kind: String,
    /// Unit of a number; empty when it has none.
    unit: String,
    /// By kind: plain text, a number, `true` / `false`, a date (`2026-01-31`), the name of the choice, or a list of names.
    #[schema(example = "Gang")]
    value: Value,
}

fn names(attribute: &AttributeFull, view: &View) -> (String, String) {
    let of = |names| name_in(names, &view.locale, &view.fallback).to_owned();
    (of(&attribute.names), of(&attribute.units))
}

pub(crate) fn response(filters: Filters, view: &View) -> ProductFiltersResponse {
    let Filters { offered, picked, counts, .. } = filters;
    let attributes = offered.into_iter().filter_map(|Offered { attribute, .. }| {
        let code = &attribute.row.code;
        let chosen = picked.iter().find(|one| one.offered.code() == code);
        let is_chosen = |value: &str| {
            chosen.is_some_and(|one| match &one.test {
                Test::OneOf(values) => values.iter().any(|known| known == value),
                Test::Between(..) => false,
            })
        };
        let found = counts.as_ref().and_then(|counts| counts.values.get(code));
        let known: Vec<(&str, Option<String>)> = match attribute.kind {
            Kind::Boolean => vec![("true", None), ("false", None)],
            _ => {
                let choices = attribute.choices.iter().map(|choice| {
                    let name = name_in(&choice.names, &view.locale, &view.fallback);
                    (choice.code.as_str(), Some(name.to_owned()))
                });
                choices.collect()
            }
        };
        let mut values: Vec<ProductFilterValueResponse> = known
            .into_iter()
            .map(|(value, name)| ProductFilterValueResponse {
                count: counts
                    .as_ref()
                    .map(|_| found.and_then(|found| found.get(value)).copied().unwrap_or(0)),
                selected: is_chosen(value),
                code: value.to_owned(),
                name,
            })
            .filter(|value| value.count != Some(0) || value.selected)
            .collect();
        if values.len() > VALUES_MAX {
            // Ngưỡng là số đếm của giá trị thứ 100; bằng ngưỡng thì giữ cho đủ 100, theo thứ tự hiển thị.
            let mut order: Vec<usize> = (0..values.len()).collect();
            order.sort_by_key(|at| (!values[*at].selected, Reverse(values[*at].count), *at));
            order.truncate(VALUES_MAX);
            let mut at = 0..;
            values.retain(|_| at.next().is_some_and(|at| order.contains(&at)));
        }
        let range = counts.as_ref().and_then(|counts| counts.ranges.get(code));
        // Không sản phẩm nào có thuộc tính này thì không hiện, trừ khi đang lọc theo nó.
        if counts.is_some() && values.is_empty() && range.is_none() && chosen.is_none() {
            return None;
        }
        let (name, unit) = names(&attribute, view);
        Some(ProductFilterResponse {
            code: code.clone(),
            name,
            kind: attribute.row.kind.clone(),
            unit,
            values,
            min: range.map(|(from, _)| from.to_f64()),
            max: range.map(|(_, to)| to.to_f64()),
        })
    });
    let attributes = attributes.collect();
    ProductFiltersResponse {
        total: counts.as_ref().map(|counts| counts.total),
        capped: counts.as_ref().is_some_and(|counts| counts.capped),
        price: counts.as_ref().and_then(|counts| counts.prices).map(|(min_minor, max_minor)| {
            let currency = view.currency.code().to_owned();
            ProductFilterPriceResponse { currency, min_minor, max_minor }
        }),
        attributes,
    }
}

/// Định nghĩa website hiện được của các giá trị `values` (không ẩn, của nút nó thấy), theo thứ tự hiển thị. Một truy vấn, và không truy vấn khi không có giá trị nào.
pub(crate) async fn definitions(
    read: &TenantRead<'_>,
    view: &View,
    values: &[ValueFull],
) -> Result<Vec<AttributeFull>, Error> {
    let mut found = every_definition(read, values).await?;
    found.retain(|one| one.row.visible && view.sees(one.row.org_id));
    Ok(found)
}

/// Như [`definitions`], kể cả thuộc tính không hiện: nội dung luật buộc công khai thì người bán không giấu được.
pub(crate) async fn every_definition<D: Queries + Sync>(
    read: &D,
    values: &[ValueFull],
) -> Result<Vec<AttributeFull>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    if values.is_empty() {
        return Ok(Vec::new());
    }
    let ids: std::collections::BTreeSet<Uuid> =
        values.iter().map(|one| one.row.attribute_id).collect();
    let find = read.find::<Attribute>().filter(Attribute::ID.is_in(ids));
    let rows = find.order_asc(Attribute::SORT_ORDER).order_asc(Attribute::ID).all().await?;
    rows.into_iter().map(AttributeFull::read).collect()
}

/// Thuộc tính của `owner` (sản phẩm hay biến thể) cho người mua. `attributes` là kết quả của [`definitions`].
pub(crate) fn shown(
    attributes: &[AttributeFull],
    values: &[ValueFull],
    owner: Uuid,
    view: &View,
) -> Vec<PublicAttributeResponse> {
    let shown = attributes.iter().filter_map(|attribute| {
        let mut own = values.iter().filter(|one| one.row.owner_id == owner);
        let found = own.find(|one| one.row.attribute_id == attribute.row.id)?;
        let value = words(attribute, &found.value, &view.locale, &view.fallback)?;
        let (name, unit) = names(attribute, view);
        let (code, kind) = (attribute.row.code.clone(), attribute.row.kind.clone());
        Some(PublicAttributeResponse { code, name, kind, unit, value })
    });
    shown.collect()
}

/// Giá trị bằng chữ của ngôn ngữ `locale`, thiếu thì `fallback`. Lựa chọn không còn khai (đã bỏ khi sản phẩm nằm trong thùng rác) thì không hiện.
pub(crate) fn words(
    attribute: &AttributeFull,
    value: &Value,
    locale: &str,
    fallback: &str,
) -> Option<Value> {
    let name = |code: &str| {
        let choice = attribute.choices.iter().find(|choice| choice.code == code)?;
        Some(Value::from(name_in(&choice.names, locale, fallback)))
    };
    match attribute.kind {
        Kind::Text => {
            let texts = value.as_object()?;
            let found = texts.get(locale).or_else(|| texts.get(fallback));
            found.or_else(|| texts.values().next()).cloned()
        }
        Kind::Number | Kind::Boolean | Kind::Date => Some(value.clone()),
        Kind::Choice => name(value.as_str()?),
        Kind::Choices => {
            let names = value.as_array()?.iter().filter_map(Value::as_str).filter_map(name);
            let names: Vec<Value> = names.collect();
            (!names.is_empty()).then(|| Value::from(names))
        }
    }
}

// ---- endpoint ----------------------------------------------------------------------------------------------------------

pub(crate) fn routes(service: Arc<PublicService>) -> Routes {
    routes![list_product_filters].with_state(service)
}

/// List what the products on sale can be filtered by, with counts.
///
/// No sign-in needed. Takes the same filters as `GET /public/products`; call it next to that list. An attribute the seller made
/// filterable also covers the product option with the same code (a colour, a size). The values of an attribute are
/// counted with the filters on the other attributes, not its own: choosing a second colour adds products. Answers carry
/// `Cache-Control` for shared caches and an `ETag`.
#[endpoint(
    get,
    path = "/public/product-filters",
    public,
    params(PublicQuery, PublicListQuery),
    responses(
        (status = 200, description = "The filters.", body = Data<ProductFiltersResponse>, etag),
        (status = 304, description = "Unchanged since the `ETag` sent in `If-None-Match`."),
        (status = 400, description = "The language is not a language code (`catalog.public_locale_invalid`) or not enabled (`catalog.locale_not_allowed`).", body = Problem),
        (status = 404, description = "The website shows no such category (`catalog.public_category_not_found`), does not have this language (`catalog.public_locale_not_found`), or does not exist (`catalog.site_not_found`).", body = Problem),
        (status = 451, description = "The category is hidden for legal reasons; code `catalog.public_restricted`.", body = Problem),
        (status = 422, description = "A parameter is missing or invalid, or `attributes` names an attribute without a filter; see `errors`.", body = Problem),
        (status = 503, description = "The server is too busy to answer in time; code `db.query_timeout`.", body = Problem),
    )
)]
async fn list_product_filters(
    State(service): State<Arc<PublicService>>,
    tenant: TenantContext,
    domain: RequestDomain,
    Query(query): Query<PublicQuery>,
    Query(filter): Query<PublicListQuery>,
) -> Result<PublicCache<Result<Data<ProductFiltersResponse>, Error>>, Error> {
    let filter = public_filter(&filter)?;
    let found = async {
        let view = view(&service, &tenant, &domain, &query).await?;
        let filters = service.filters(&tenant, &view, &filter, COUNTED_MAX).await?;
        let next_change = filters.next_change;
        Ok((Data { data: response(filters, &view) }, next_change))
    };
    answer_until(found.await)
}
