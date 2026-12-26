//! Thuế của giá: chỗ nối duy nhất của module với bảng thuế trong `modules_money` (`RuleBook::vietnam`). Module KHÔNG tính thuế của đơn
//! hàng; nó chỉ cần thuế để so giá chưa gồm thuế với giá đã gồm thuế, và để kiểm nhãn `tax_category`.
//!
//! - **Ngày:** mức thuế chọn theo ngày ở Việt Nam của LÚC HỎI, vì ở đây chỉ hiện và so giá. Thuế thật của một lần bán theo ngày phát sinh
//!   thuế (giao hàng, thu tiền trước với dịch vụ), do `orders` / `finance` chọn: giá xem ngày 31/12 mà giao ngày 01/01 thì mức có thể khác.
//! - **Chỉ VND** có mức thuế: bán bằng tiền khác là bán ở nơi có luật khác, như [`prices::untaxed_allowed`](crate::prices::untaxed_allowed).
//! - Nhãn trống hay lạ thì KHÔNG có mức thuế, không đoán: giá chưa thuế của hàng đó không so được nên không áp dụng.

mod http;
#[cfg(test)]
mod tests;
mod tools;

use std::collections::BTreeSet;

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use modules_money::{Money, MoneyError, RateRule, RoundingMode, RuleBook, TaxTreatment, Taxed};
use uuid::Uuid;

use crate::Core;
use crate::categories::fail_if;
use crate::products::{ProductFull, ProductService};
use crate::products_edit::Edit;
use crate::products_write::{self as write, Clash};

/// Số sản phẩm tối đa mỗi lệnh đổi nhãn: mỗi sản phẩm đi đủ đường sửa của nó trong một transaction chung.
pub(crate) const PRODUCTS_MAX: usize = 100;

pub(crate) fn start(context: &mut StartContext<'_>, core: &Core) -> Result<(), Error> {
    context.tools(tools::all(&core.products))?;
    context.routes(http::routes(core.products.clone()))
}

/// Lỗi của thư viện tiền ở chỗ dữ liệu đã kiểm: là lỗi của chương trình, không phải của người gửi.
pub(crate) fn unexpected(error: MoneyError) -> Error {
    Error::internal(error)
}

fn book() -> Result<&'static RuleBook, Error> {
    RuleBook::vietnam().map_err(unexpected)
}

/// Cách tính thuế của một hàng vào một ngày.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tax {
    pub treatment: TaxTreatment,
    rounding: RoundingMode,
    currency: Currency,
}

impl Tax {
    /// Thuế của hàng mang nhãn `category`, lúc `at`. `None`: không biết (không phải VND, chưa có nhãn, nhãn không có trong bảng ngày đó).
    pub(crate) fn on(currency: Currency, category: Option<&str>, at: Timestamp) -> Option<Tax> {
        if currency != Currency::VND {
            return None;
        }
        let book = RuleBook::vietnam().ok()?;
        let day = book.day_of(at);
        Some(Tax {
            treatment: book.treatment_on(category?, day).ok()?,
            rounding: book.policy_on(day).ok()?.tax_rounding,
            currency,
        })
    }

    /// Giá chưa thuế `net_minor` thành giá gồm thuế. `None`: quá lớn.
    fn gross(self, net_minor: i64) -> Option<i64> {
        let net = Money::new(net_minor, self.currency);
        let taxed = Taxed::from_net(net, self.treatment.rate(), self.rounding).ok()?;
        Some(taxed.gross().minor())
    }
}

/// Giá `amount_minor` khi gồm thuế, để so hai giá khác cách gồm thuế. `None`: không biết thuế của hàng.
pub(crate) fn with_tax(amount_minor: i64, tax_included: bool, tax: Option<Tax>) -> Option<i64> {
    if tax_included { Some(amount_minor) } else { tax?.gross(amount_minor) }
}

/// Ngày ở Việt Nam của lúc `at`.
pub(crate) fn day_of(at: Timestamp) -> Result<Date, Error> {
    Ok(book()?.day_of(at))
}

/// Một nhãn và các mức của nó theo ngày.
#[derive(Debug, Clone)]
pub(crate) struct Category {
    pub code: &'static str,
    /// Cũ trước.
    pub rules: Vec<&'static RateRule>,
}

/// Mọi nhãn của bảng thuế, theo thứ tự trong bảng.
pub(crate) fn categories() -> Result<Vec<Category>, Error> {
    let mut found: Vec<Category> = Vec::new();
    for rule in book()?.rates() {
        match found.iter_mut().find(|one| one.code == rule.category) {
            Some(category) => category.rules.push(rule),
            None => found.push(Category { code: &rule.category, rules: vec![rule] }),
        }
    }
    for category in &mut found {
        category.rules.sort_by_key(|rule| rule.effective_from);
    }
    Ok(found)
}

/// Kiểm nhãn vừa gõ có trong bảng thuế, ở máy chủ theo luật Việt Nam. Nhãn đang lưu thì không kiểm lại: sửa thứ khác của hàng có nhãn cũ, nhập
/// lại file đã xuất vẫn được.
pub(crate) fn check_known(
    field: &'static str,
    given: Option<&str>,
    law: bool,
    problems: &mut Vec<FieldError>,
) -> Result<(), Error> {
    let Some(given) = given.filter(|_| law) else { return Ok(()) };
    let known = categories()?;
    if known.iter().any(|one| one.code == given) {
        return Ok(());
    }
    let codes: Vec<String> = known.iter().map(|one| format!("`{}`", one.code)).collect();
    problems.push(
        FieldError::new(field, "unknown", "must be one of the tax categories: {codes}")
            .with_param("codes", codes.join(", ")),
    );
    Ok(())
}

impl ProductService {
    /// Đổi nhãn thuế của nhiều sản phẩm: được hết hoặc không gì cả. `from`: nhãn người gửi nghĩ chúng đang mang. Người quản trị chọn từng
    /// sản phẩm; máy không đoán được hàng nào thuộc diện giảm thuế.
    pub(crate) async fn change_tax_category(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        product_ids: &[Uuid],
        from: Option<&str>,
        to: &str,
    ) -> Result<Vec<ProductFull>, Error> {
        let mut problems = Vec::new();
        if !(1..=PRODUCTS_MAX).contains(&product_ids.len()) {
            problems.push(
                FieldError::new("product_ids", "length", "must have 1 to {items_max} entries")
                    .with_param("items_max", PRODUCTS_MAX),
            );
        }
        // Theo thứ tự ID như mọi lệnh khoá nhiều sản phẩm.
        let ids: BTreeSet<Uuid> = product_ids.iter().copied().collect();
        if ids.len() != product_ids.len() {
            problems.push(FieldError::new("product_ids", "duplicate", "lists the same id twice"));
        }
        let shop = self.shops.of(tenant).await?;
        let to = crate::products_check::tax_category("to", to, &mut problems);
        if to.is_none() && problems.is_empty() {
            problems.push(FieldError::new("to", "required", "must be a tax category"));
        }
        if problems.is_empty() {
            check_known("to", to.as_deref(), shop.law, &mut problems)?;
        }
        fail_if(problems)?;
        for id in &ids {
            self.book_due_prices(tenant, *id).await?;
        }
        // Chuỗi rỗng: hàng chưa có nhãn, như bộ lọc `tax_category` của danh sách.
        let from = from.map(|one| Some(one.trim().to_owned()).filter(|one| !one.is_empty()));
        let edit = Edit::TaxCategory { from, to };
        let attempt = async || {
            let transaction = tenant.db().begin_write().await?;
            let mut changed = Vec::with_capacity(ids.len());
            for id in &ids {
                let (shop, edit) = (&shop, edit.clone());
                let done =
                    self.edit_within(&transaction, tenant, principal, shop, *id, edit, None).await;
                changed.push(match write::settle(done)? {
                    Ok(full) => full,
                    Err(Clash::AutoSlug(error) | Clash::Other(error)) => return Err(error),
                    // Lệnh này không ghi SKU hay mã vạch.
                    Err(Clash::Codes(_)) => return Err(Error::internal("a code clashed")),
                });
            }
            transaction.commit().await?;
            Ok(changed)
        };
        tenant.db().write_with_retry(attempt).await
    }
}

/// 409: sản phẩm không mang nhãn người gửi nghĩ.
pub(crate) fn moved(id: Uuid, found: Option<&str>) -> Error {
    Error::conflict(
        "catalog.tax_category_moved",
        "The product `{id}` has the tax category `{found}` now, not the one you expected. Nothing was changed.",
    )
    .with_param("id", id)
    .with_param("found", found.unwrap_or("-"))
}
