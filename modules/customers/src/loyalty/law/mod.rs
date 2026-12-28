//! Gói luật của chương trình khách hàng thường xuyên (`vn.json`): hạn mức và hàng không được khuyến mại, mỗi mục có ngày hiệu lực và căn cứ. Đổi luật là đổi dữ liệu.
//!
//! Danh sách hàng cấm giống hệt của `promotions` (`server/tests/law.rs` so hai file): hai module không phụ thuộc nhau nên mỗi bên giữ một bản.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Date;
use modules_money::Ratio;
use serde::Deserialize;

/// Mức giảm tối đa trên giá ngay trước khuyến mại, cộng cả khuyến mại khác trên cùng hàng.
pub(crate) const PRICE_CUT: &str = "price_cut";
/// Tổng giá trị dùng để khuyến mại trên tổng giá trị hàng được khuyến mại, của cả chương trình.
pub(crate) const PROGRAM: &str = "program";
/// Dưới tuổi này là trẻ em.
pub(crate) const CHILD: &str = "child";
/// Từ tuổi này mới được khuyến mại rượu, bia.
pub(crate) const ADULT: &str = "adult";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pack {
    #[serde(rename = "reviewed")]
    _reviewed: String,
    rules: Vec<Rule>,
    ages: Vec<Age>,
    adults_only: Vec<Ban>,
    banned: Vec<Ban>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    code: String,
    share: String,
    from: String,
    to: Option<String>,
    #[serde(rename = "basis")]
    _basis: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Age {
    code: String,
    years: i32,
    from: String,
    to: Option<String>,
    #[serde(rename = "basis")]
    _basis: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ban {
    #[serde(rename = "code")]
    _code: String,
    groups: Vec<String>,
    from: String,
    to: Option<String>,
    #[serde(rename = "basis")]
    _basis: String,
}

static PACK: LazyLock<Result<Pack, String>> =
    LazyLock::new(|| serde_json::from_str(include_str!("vn.json")).map_err(|e| e.to_string()));

fn pack() -> Result<&'static Pack, Error> {
    PACK.as_ref().map_err(|error| Error::internal(error.as_str()))
}

fn holds(from: &str, to: Option<&str>, day: Date) -> Result<bool, Error> {
    let date = |raw: &str| Date::parse_from_str(raw, "%Y-%m-%d").map_err(Error::internal);
    Ok(date(from)? <= day && to.map(date).transpose()?.is_none_or(|last| day <= last))
}

/// Hạn mức `code` vào ngày `day`. Không có quy tắc cho ngày đó là lỗi, không đoán.
pub(crate) fn share(code: &str, day: Date) -> Result<Ratio, Error> {
    for rule in pack()?.rules.iter().filter(|rule| rule.code == code) {
        if holds(&rule.from, rule.to.as_deref(), day)? {
            return format!("{}%", rule.share).parse().map_err(Error::internal);
        }
    }
    Err(Error::internal(format!(
        "the law pack has no rule `{code}` for {}",
        day.format("%Y-%m-%d")
    )))
}

/// Mức tuổi `code` theo luật của ngày `day`.
pub(crate) fn age(code: &str, day: Date) -> Result<i32, Error> {
    for age in pack()?.ages.iter().filter(|age| age.code == code) {
        if holds(&age.from, age.to.as_deref(), day)? {
            return Ok(age.years);
        }
    }
    Err(Error::internal(format!("the law pack has no age `{code}`")))
}

/// Mã các nhóm hàng (`catalog::api::SaleConditions::groups`) không được khuyến mại vào ngày `day` cho người này: không tích điểm, không trả bằng điểm. Chưa biết tuổi thì `adult` là `false`.
pub(crate) fn banned_groups(day: Date, adult: bool) -> Result<BTreeSet<&'static str>, Error> {
    let (mut found, pack) = (BTreeSet::new(), pack()?);
    for ban in pack.banned.iter().chain(pack.adults_only.iter().filter(|_| !adult)) {
        if holds(&ban.from, ban.to.as_deref(), day)? {
            found.extend(ban.groups.iter().map(String::as_str));
        }
    }
    Ok(found)
}

/// Các nhóm hàng chỉ được khuyến mại cho người đủ 18 tuổi, vào ngày `day`.
pub(crate) fn adults_only(day: Date) -> Result<BTreeSet<&'static str>, Error> {
    let anyone = banned_groups(day, true)?;
    Ok(banned_groups(day, false)?.into_iter().filter(|group| !anyone.contains(group)).collect())
}

/// Gói đọc được, và có đủ quy tắc cho hôm nay. Gọi lúc khởi động.
pub(crate) fn check(day: Date) -> Result<(), Error> {
    share(PRICE_CUT, day)?;
    share(PROGRAM, day)?;
    age(CHILD, day)?;
    age(ADULT, day)?;
    banned_groups(day, false).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goi_luat_doc_duoc() {
        let day = Date::new(2026, 12, 27).unwrap();
        check(day).unwrap();
        assert_eq!(share(PRICE_CUT, day).unwrap(), Ratio::percent(50).unwrap());
        assert!(banned_groups(day, true).unwrap().contains("label-07"));
        // Bia: chỉ người từ 18 tuổi.
        assert!(!banned_groups(day, true).unwrap().contains("beer"));
        assert!(banned_groups(day, false).unwrap().contains("beer"));
        // Hồ sơ và chương trình cùng một tuổi trẻ em.
        assert_eq!(age(CHILD, day).unwrap(), crate::law::CHILD_UNDER);
        assert!(share(PRICE_CUT, Date::new(2020, 1, 1).unwrap()).is_err());
    }
}
