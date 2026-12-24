//! Điều kiện của bộ sưu tập: kiểm lúc ghi, và thành câu lọc lúc website hỏi. Trong một loại là HOẶC (một trong các danh mục), giữa các
//! loại là VÀ.
//!
//! Danh mục hay thương hiệu nêu trong điều kiện mà đã bị xoá thì không sản phẩm nào khớp nó nữa: điều kiện không tự rộng ra.

use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Cond, Queries as _, TenantRead, TenantTx};
use autoxide_kernel::error::{Error, ErrorKind, FieldError};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::attributes::definitions::Kind;
use crate::attributes::entity::Attribute;
use crate::attributes::filter::{self, Picked};
use crate::entity::{Brand, Category, Product, ProductCategory};
use crate::price_spans;
use crate::prices::AMOUNT_MAX;
use crate::products_check as check;
use crate::public::View;
use crate::public_list::Deadline;
use crate::{scope, tree};

const CATEGORIES_MAX: usize = 20;
const BRANDS_MAX: usize = 20;
const NEW_DAYS_MAX: i32 = 365;

/// Khoảng giá, gồm cả hai đầu, bằng tiền tệ lúc đặt: khách đổi tiền tệ bán thì số cũ không còn nghĩa nên không khớp gì.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PriceRange {
    pub currency: String,
    pub from_minor: i64,
    pub to_minor: i64,
}

/// Điều kiện đã kiểm, cũng là dạng lưu. Rỗng hay `None`: không lọc theo loại đó; ít nhất một loại phải có.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Rules {
    #[serde(default)]
    pub category_ids: Vec<Uuid>,
    #[serde(default)]
    pub brand_ids: Vec<Uuid>,
    #[serde(default)]
    pub price: Option<PriceRange>,
    /// Mở bán lần đầu trong chừng này ngày.
    #[serde(default)]
    pub new_days: Option<i32>,
    /// Cùng dạng với tham số `attributes` của danh sách công khai; rỗng: không lọc.
    #[serde(default)]
    pub attributes: String,
}

/// Điều kiện gửi lên, chưa kiểm.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct RulesInput {
    pub category_ids: Vec<Uuid>,
    pub brand_ids: Vec<Uuid>,
    pub price_from_minor: Option<i64>,
    pub price_to_minor: Option<i64>,
    pub new_days: Option<i32>,
    pub attributes: Option<String>,
}

impl RulesInput {
    /// Phần kiểm không cần database.
    pub(crate) fn check(self, selling: Currency, problems: &mut Vec<FieldError>) -> Rules {
        check::ids("rules.category_ids", &self.category_ids, CATEGORIES_MAX, problems);
        check::ids("rules.brand_ids", &self.brand_ids, BRANDS_MAX, problems);
        if self.new_days.is_some_and(|days| !(1..=NEW_DAYS_MAX).contains(&days)) {
            problems.push(
                FieldError::new("rules.new_days", "range", "must be 1 to {max}")
                    .with_param("max", NEW_DAYS_MAX),
            );
        }
        let mut amount = |field: &'static str, given: Option<i64>, none: i64| {
            if given.is_some_and(|given| !(0..=AMOUNT_MAX).contains(&given)) {
                problems.push(
                    FieldError::new(
                        field,
                        "range",
                        "must be 0 to {amount_max}, in the smallest unit of the currency",
                    )
                    .with_param("amount_max", AMOUNT_MAX),
                );
            }
            given.unwrap_or(none)
        };
        let from_minor = amount("rules.price_from_minor", self.price_from_minor, 0);
        let to_minor = amount("rules.price_to_minor", self.price_to_minor, AMOUNT_MAX);
        if from_minor > to_minor {
            problems.push(FieldError::new(
                "rules.price_to_minor",
                "range",
                "must not be lower than `price_from_minor`",
            ));
        }
        let attributes = self.attributes.unwrap_or_default().trim().to_owned();
        if let Err(error) = filter::parse(Some(&attributes)) {
            // Cùng luật và cùng câu báo với tham số lọc của website, dưới tên trường ở đây.
            problems.extend(error.fields().iter().cloned().map(renamed));
        }
        let priced = self.price_from_minor.is_some() || self.price_to_minor.is_some();
        let currency = selling.code().to_owned();
        let rules = Rules {
            category_ids: self.category_ids,
            brand_ids: self.brand_ids,
            price: priced.then_some(PriceRange { currency, from_minor, to_minor }),
            new_days: self.new_days,
            attributes,
        };
        if rules == Rules::default() {
            problems.push(FieldError::new("rules", "required", "needs at least one condition"));
        }
        rules
    }
}

/// Lỗi của `attributes::filter`, dưới tên trường của điều kiện.
fn renamed(mut problem: FieldError) -> FieldError {
    problem.field = "rules.attributes".into();
    problem
}

/// Danh mục, thương hiệu, thuộc tính MỚI nêu trong `rules` (so với `before`) dùng được ở nút `org`: của nút đó hay nút trên. Của nhánh khác
/// báo như không có.
pub(crate) async fn ensure_usable(
    transaction: &TenantTx,
    tenant: &TenantContext,
    org: Uuid,
    before: &Rules,
    rules: &Rules,
) -> Result<(), Error> {
    let fresh = |now: &[Uuid], old: &[Uuid]| -> Vec<Uuid> {
        now.iter().copied().filter(|id| !old.contains(id)).collect()
    };
    let categories = fresh(&rules.category_ids, &before.category_ids);
    let brands = fresh(&rules.brand_ids, &before.brand_ids);
    let attributes = if rules.attributes == before.attributes {
        Vec::new()
    } else {
        filter::parse(Some(&rules.attributes))?
    };
    if categories.is_empty() && brands.is_empty() && attributes.is_empty() {
        return Ok(());
    }
    let chain = scope::chain(transaction, tenant, org).await?;
    let mut problems = Vec::new();
    let find = transaction.find::<Category>().filter(Category::ID.is_in(categories.clone()));
    let found = find.filter(Category::ORG_ID.is_in(chain.clone())).select((Category::ID,));
    if found.all().await?.len() != categories.len() {
        problems.push(FieldError::new(
            "rules.category_ids",
            "not_found",
            "lists a category that does not exist",
        ));
    }
    let find = transaction.find::<Brand>().filter(Brand::ID.is_in(brands.clone()));
    let found = find.filter(Brand::ORG_ID.is_in(chain.clone())).select((Brand::ID,));
    if found.all().await?.len() != brands.len() {
        problems.push(FieldError::new(
            "rules.brand_ids",
            "not_found",
            "lists a brand that does not exist",
        ));
    }
    if !attributes.is_empty() {
        let find = transaction
            .find::<Attribute>()
            .filter(Attribute::ORG_ID.is_in(chain))
            .filter(Attribute::CODE.is_in(attributes.iter().map(|one| one.code().to_owned())))
            .filter(Attribute::FILTERABLE.eq(true))
            .filter(Attribute::VISIBLE.eq(true));
        let known = find.select((Attribute::CODE, Attribute::KIND)).all().await?;
        for asked in &attributes {
            // Mã có thể khai ở nhiều nút, khác kiểu: đúng với một định nghĩa là được.
            let mut kinds = known.iter().filter(|(code, _)| code == asked.code()).peekable();
            if kinds.peek().is_none() {
                problems.push(FieldError::new(
                    "rules.attributes",
                    "not_found",
                    "names an attribute without a filter here",
                ));
                continue;
            }
            let checked =
                kinds.filter_map(|(_, kind)| Kind::parse(kind)).map(|kind| asked.fits(kind));
            let failed: Result<(), Error> = checked.reduce(Result::or).unwrap_or(Ok(()));
            if let Err(error) = failed {
                problems.extend(error.fields().iter().cloned().map(renamed));
            }
        }
    }
    crate::categories::fail_if(problems)
}

/// Điều kiện lúc website hỏi.
pub(crate) struct Wanted {
    /// Mọi điều kiện trừ giá.
    pub products: Cond<Product>,
    /// Giá người mua trả tại website.
    pub prices: price_spans::PriceRange,
    /// Thuộc tính mà chính biến thể khớp giá phải có.
    pub picked: Vec<Picked>,
}

impl Wanted {
    /// Chỉ các sản phẩm này, không điều kiện nào khác.
    pub(crate) fn among(products: Cond<Product>) -> Wanted {
        Wanted { products, prices: price_spans::PriceRange::default(), picked: Vec::new() }
    }
}

impl Rules {
    pub(crate) fn read(raw: &str) -> Result<Rules, Error> {
        crate::options::from_json(raw)
    }

    /// `None`: không sản phẩm nào khớp được. Tối đa một câu mỗi cấp danh mục.
    pub(crate) async fn wanted(
        &self,
        read: &TenantRead<'_>,
        view: &View,
        now: Timestamp,
        deadline: Deadline,
    ) -> Result<Option<Wanted>, Error> {
        let mut products = Cond::all();
        if !self.category_ids.is_empty() {
            // Cả danh mục đang ẩn: người bán dùng nó để gom hàng cho bộ sưu tập, còn hàng thì vẫn phải đang bán.
            let below = tree::forest(read, &self.category_ids).await?;
            let listed = read.sub(ProductCategory::PRODUCT_ID);
            let listed = listed.filter(ProductCategory::CATEGORY_ID.is_in(below));
            products = products.with(Product::ID.in_sub(listed));
        }
        if !self.brand_ids.is_empty() {
            products =
                products.with(Product::BRAND_ID.is_in(self.brand_ids.iter().copied().map(Some)));
        }
        if let Some(days) = self.new_days {
            let since = now - Duration::from_days(i64::from(days));
            products = products.with(Product::FIRST_ACTIVE_AT.gte(Some(since)));
        }
        let prices = match &self.price {
            Some(range) if range.currency != view.currency.code() => return Ok(None),
            Some(range) => price_spans::PriceRange {
                min_minor: Some(range.from_minor),
                max_minor: Some(range.to_minor),
            },
            None => price_spans::PriceRange::default(),
        };
        let asked = filter::parse(Some(&self.attributes))?;
        let picked = match filter::resolve(read, view, &asked, deadline.left()).await {
            // Thuộc tính đã bị xoá, thôi cho lọc, hay ở lại khách cũ: điều kiện không khớp gì, không phải lỗi của người đọc.
            Err(error) if error.kind() == ErrorKind::Validation => return Ok(None),
            picked => picked?,
        };
        Ok(Some(Wanted { products, prices, picked }))
    }
}

#[cfg(test)]
mod unit {
    use super::*;

    fn problems(input: RulesInput) -> Vec<String> {
        let mut problems = Vec::new();
        input.check(Currency::VND, &mut problems);
        problems.iter().map(|one| format!("{}:{}", one.field, one.code)).collect()
    }

    #[test]
    fn kiem_dieu_kien() {
        let id = Uuid::now_v7();
        for (input, expected) in [
            (RulesInput::default(), vec!["rules:required"]),
            (RulesInput { new_days: Some(0), ..Default::default() }, vec!["rules.new_days:range"]),
            (RulesInput { new_days: Some(365), ..Default::default() }, vec![]),
            (
                RulesInput { brand_ids: vec![id, id], ..Default::default() },
                vec!["rules.brand_ids:duplicate"],
            ),
            (
                RulesInput {
                    price_from_minor: Some(2),
                    price_to_minor: Some(1),
                    ..Default::default()
                },
                vec!["rules.price_to_minor:range"],
            ),
            (
                RulesInput { price_from_minor: Some(-1), ..Default::default() },
                vec!["rules.price_from_minor:range"],
            ),
            (RulesInput { price_to_minor: Some(0), ..Default::default() }, vec![]),
        ] {
            assert_eq!(problems(input), expected);
        }
    }
}
