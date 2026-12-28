//! Lọc danh sách công khai theo thuộc tính và tuỳ chọn: `attributes=mau:do,xanh;co:m;nang:2..5`.
//!
//! Trong một mã là HOẶC, giữa các mã là VÀ, và mọi điều kiện phải đúng ở CÙNG một biến thể đang bán.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use autoxide_kernel::db::{AcceptedBy, Col, Cond, Queries, Record, Tenant, TenantRead};
use autoxide_kernel::error::{Error, FieldError};
use uuid::Uuid;

use super::definitions::{AttributeFull, Kind};
use super::entity::{Attribute, FROM_OPTION, Facet};
use super::values::Decimal;
use crate::entity::Variant;
use crate::options::{self, Names};
use crate::public::View;

/// Mỗi thuộc tính đang lọc là thêm một câu đếm (`public.rs`).
const FILTERS_MAX: usize = 8;
const VALUES_MAX: usize = 50;
const RAW_MAX: usize = 4000;
/// Trần thời gian của danh sách (mỗi câu) và của cả một lượt đếm: endpoint không đăng nhập, câu nặng nhẹ theo thứ người gọi gửi. Quá thì 503.
pub(crate) const TIME_LIMIT: Duration = Duration::from_secs(3);
/// Số định nghĩa cùng mã tối đa được đọc danh sách lựa chọn (mỗi khối tới 64 KB). Lọc và đếm thì theo mọi định nghĩa cùng mã.
const CHOICES_FROM_MAX: usize = 10;
/// Số định nghĩa tối đa xét khi chọn bộ lọc (chỉ đọc vài cột).
const CANDIDATES_MAX: u64 = 2_000;

/// Một thuộc tính đang lọc, chưa tra định nghĩa.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Asked {
    code: String,
    values: Vec<String>,
}

/// Một bộ lọc website cho dùng: mọi định nghĩa công khai cùng mã, cùng kiểu mà website thấy.
///
/// Chỉ mục lọc nêu định nghĩa nào sinh ra từng dòng, và chỉ dòng của các định nghĩa ở đây được đọc: định nghĩa nội bộ của một nhánh có trùng mã cũng
/// không lộ giá trị.
#[derive(Debug, Clone)]
pub(crate) struct Offered {
    /// Của nút gần website nhất; `choices` gồm cả lựa chọn chỉ các định nghĩa khác có.
    pub attribute: AttributeFull,
    pub sources: Vec<Uuid>,
}

impl Offered {
    pub(crate) fn code(&self) -> &str {
        &self.attribute.row.code
    }

    /// Dòng chỉ mục của bộ lọc này. Kiểu có lựa chọn thì gồm cả tuỳ chọn cùng mã (màu, cỡ).
    fn sources(&self) -> Vec<Uuid> {
        let options = self.attribute.kind.has_choices().then_some(FROM_OPTION);
        self.sources.iter().copied().chain(options).collect()
    }
}

/// Dòng chỉ mục của các bộ lọc `offered`, cùng có hay cùng không có lựa chọn.
pub(crate) fn rows_of(offered: &[&Offered]) -> Cond<Facet> {
    let sources: BTreeSet<Uuid> = offered.iter().flat_map(|one| one.sources()).collect();
    Cond::all()
        .with(Facet::SOURCE_ID.is_in(sources))
        .with(Facet::CODE.is_in(offered.iter().map(|one| one.code().to_owned())))
}

/// Điều kiện đã tra định nghĩa.
#[derive(Debug, Clone)]
pub(crate) struct Picked {
    pub offered: Offered,
    pub test: Test,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Test {
    /// Một trong các giá trị.
    OneOf(Vec<String>),
    /// Số từ … tới …, gồm cả hai đầu.
    Between(Decimal, Decimal),
}

impl Asked {
    pub(crate) fn code(&self) -> &str {
        &self.code
    }

    /// Giá trị hợp với thuộc tính kiểu `kind`: kiểu số thì phải là khoảng.
    pub(crate) fn fits(&self, kind: Kind) -> Result<(), Error> {
        test(kind, &self.values).map(drop)
    }
}

fn invalid(problem: FieldError) -> Error {
    Error::validation(vec![problem])
}

fn shape() -> Error {
    invalid(FieldError::new(
        "attributes",
        "format",
        "must look like `color:red,blue;size:m;weight:2..5`",
    ))
}

/// Đọc tham số `attributes`; trống là không lọc.
pub(crate) fn parse(raw: Option<&str>) -> Result<Vec<Asked>, Error> {
    let raw = raw.unwrap_or_default().trim();
    if raw.len() > RAW_MAX {
        return Err(invalid(FieldError::new(
            "attributes",
            "length",
            "is too long; use fewer attributes or values",
        )));
    }
    let mut asked: Vec<Asked> = Vec::new();
    for part in raw.split(';').map(str::trim).filter(|part| !part.is_empty()) {
        let (code, values) = part.split_once(':').ok_or_else(shape)?;
        let mut values: Vec<String> =
            values.split(',').map(|value| value.trim().to_owned()).collect();
        values.sort_unstable();
        values.dedup();
        if values.iter().any(String::is_empty) {
            return Err(shape());
        }
        let code = code.trim().to_owned();
        if asked.iter().any(|one| one.code == code) {
            return Err(invalid(FieldError::new(
                "attributes",
                "duplicate",
                "names the same attribute twice",
            )));
        }
        if values.len() > VALUES_MAX || asked.len() == FILTERS_MAX {
            return Err(invalid(
                FieldError::new(
                    "attributes",
                    "length",
                    "must have at most {filters_max} attributes with at most {values_max} values each",
                )
                .with_param("filters_max", FILTERS_MAX)
                .with_param("values_max", VALUES_MAX),
            ));
        }
        asked.push(Asked { code, values });
    }
    Ok(asked)
}

/// Tra định nghĩa của các thuộc tính đang lọc. Thuộc tính không có, không lọc được, hay của nhánh khác đều báo như nhau.
pub(crate) async fn resolve(
    read: &TenantRead<'_>,
    view: &View,
    asked: &[Asked],
    limit: Duration,
) -> Result<Vec<Picked>, Error> {
    if asked.is_empty() {
        return Ok(Vec::new());
    }
    let codes = asked.iter().map(|one| one.code.clone()).collect();
    let known = offered(read, view, Some(codes), FILTERS_MAX, limit).await?;
    let picked = asked.iter().map(|one| {
        let found = known.iter().find(|known| known.code() == one.code);
        let offered = found.cloned().ok_or_else(|| {
            invalid(FieldError::new(
                "attributes",
                "not_found",
                "names an attribute this website has no filter for",
            ))
        })?;
        let test = test(offered.attribute.kind, &one.values)?;
        Ok(Picked { offered, test })
    });
    picked.collect()
}

/// Các bộ lọc website này cho dùng, theo thứ tự hiển thị, tối đa `most`; `codes`: chỉ các mã này. Danh sách và bộ đếm cùng hỏi hàm này nên
/// luôn hiểu một mã như nhau. Hai truy vấn.
pub(crate) async fn offered(
    read: &TenantRead<'_>,
    view: &View,
    codes: Option<Vec<String>>,
    most: usize,
    limit: Duration,
) -> Result<Vec<Offered>, Error> {
    let mut find = read
        .find::<Attribute>()
        .filter(Attribute::FILTERABLE.eq(true))
        .filter(Attribute::VISIBLE.eq(true));
    if let Some(units) = &view.units {
        find = find.filter(Attribute::ORG_ID.is_in(units.clone()));
    }
    if let Some(codes) = codes {
        find = find.filter(Attribute::CODE.is_in(codes));
    }
    let find = find.order_asc(Attribute::SORT_ORDER).order_asc(Attribute::ID).limit(CANDIDATES_MAX);
    // Chưa đọc danh sách lựa chọn, có thể dài.
    let columns =
        (Attribute::ID, Attribute::ORG_ID, Attribute::CODE, Attribute::KIND, Attribute::UNITS);
    let found = find.within(limit).select(columns).all().await?;
    let distance =
        |org: Uuid| view.units.iter().flatten().position(|unit| *unit == org).unwrap_or(usize::MAX);
    // Vị trí của một mã là chỗ định nghĩa đầu tiên của nó.
    let mut groups: Vec<Vec<Candidate>> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (id, org, code, kind, units) in found {
        let kind = Kind::parse(&kind).ok_or_else(|| Error::internal("unknown attribute kind"))?;
        let units = options::from_json(&units)?;
        let candidate = Candidate { id, distance: distance(org), kind, units };
        match at.get(&code).and_then(|index| groups.get_mut(*index)) {
            Some(group) => group.push(candidate),
            None => {
                at.insert(code, groups.len());
                groups.push(vec![candidate]);
            }
        }
    }
    groups.truncate(most);
    for group in &mut groups {
        // Gần website trước; bằng nhau thì giữ thứ tự hiển thị (sắp ổn định).
        group.sort_by_key(|one| one.distance);
        let Some(first) = group.first().cloned() else { continue };
        group.retain(|one| one.id == first.id || one.same_as(&first));
    }
    let ids = groups.iter().flat_map(|group| group.iter().take(CHOICES_FROM_MAX));
    let ids: Vec<Uuid> = ids.map(|one| one.id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let find = read.find::<Attribute>().filter(Attribute::ID.is_in(ids));
    let mut full: HashMap<Uuid, AttributeFull> = HashMap::new();
    for row in find.within(limit).all().await? {
        full.insert(row.id, AttributeFull::read(row)?);
    }
    let offered = groups.into_iter().filter_map(|group| {
        let sources: Vec<Uuid> = group.iter().map(|one| one.id).collect();
        let mut definitions = sources.iter().filter_map(|id| full.remove(id));
        let mut attribute = definitions.next()?;
        for choice in definitions.flat_map(|other| other.choices) {
            if !attribute.choices.iter().any(|known| known.code == choice.code) {
                attribute.choices.push(choice);
            }
        }
        Some(Offered { attribute, sources })
    });
    Ok(offered.collect())
}

/// Một định nghĩa đang xét, chưa đọc danh sách lựa chọn.
#[derive(Debug, Clone)]
struct Candidate {
    id: Uuid,
    distance: usize,
    kind: Kind,
    units: Names,
}

impl Candidate {
    /// Gộp chung một bộ lọc được với `first`. Khác kiểu hay khác đơn vị (kg với g) thì giá trị không so với nhau được. Đơn vị chỉ so ở các ngôn
    /// ngữ cả hai cùng có: thiếu một bản dịch không phải là đơn vị khác.
    fn same_as(&self, first: &Candidate) -> bool {
        if self.kind.has_choices() && first.kind.has_choices() {
            return true;
        }
        let mut shared = self.units.iter().filter(|(locale, _)| first.units.contains_key(*locale));
        let same_unit = if self.units.is_empty() || first.units.is_empty() {
            self.units == first.units
        } else {
            let mut any = false;
            shared.all(|(locale, unit)| {
                any = true;
                first.units.get(locale) == Some(unit)
            }) && any
        };
        self.kind == first.kind && same_unit
    }
}

fn test(kind: Kind, values: &[String]) -> Result<Test, Error> {
    if kind != Kind::Number {
        return Ok(Test::OneOf(values.to_vec()));
    }
    let wrong = || {
        invalid(FieldError::new(
            "attributes",
            "range",
            "must give a number attribute as `2..5`, `2..`, `..5` or `2.5`",
        ))
    };
    let number = |text: &str| -> Result<Decimal, Error> {
        text.parse::<f64>().ok().and_then(Decimal::from_f64).ok_or_else(wrong)
    };
    let [range] = values else { return Err(wrong()) };
    let Some((from, to)) = range.split_once("..") else {
        let exactly = number(range)?;
        return Ok(Test::Between(exactly, exactly));
    };
    let from = if from.is_empty() { Decimal::MIN } else { number(from)? };
    let to = if to.is_empty() { Decimal::MAX } else { number(to)? };
    if from > to {
        return Err(wrong());
    }
    Ok(Test::Between(from, to))
}

/// Biến thể đạt mọi điều kiện.
pub(crate) fn matching<'a, D: Queries>(
    read: &D,
    picked: impl IntoIterator<Item = &'a Picked>,
) -> Cond<Variant>
where
    Tenant: AcceptedBy<D::Access>,
{
    carried(read, picked, Variant::ID)
}

/// Như [`matching`], cho bảng `R` có cột `variant` là ID biến thể.
pub(crate) fn carried<'a, D: Queries, R: Record>(
    read: &D,
    picked: impl IntoIterator<Item = &'a Picked>,
    variant: Col<R, Uuid>,
) -> Cond<R>
where
    Tenant: AcceptedBy<D::Access>,
{
    picked.into_iter().fold(Cond::all(), |all, one| {
        let rows = read.sub(Facet::VARIANT_ID).filter(rows_of(&[&one.offered]));
        let rows = match &one.test {
            Test::OneOf(values) => rows.filter(Facet::VALUE.is_in(values.clone())),
            Test::Between(from, to) => {
                rows.filter(Facet::VALUE.gte(from.key())).filter(Facet::VALUE.lte(to.key()))
            }
        };
        // `in_sub`, không phải `exists_in`: giá trị hiếm thì câu con ngắn, SQLite không phải dò mọi sản phẩm (đo 30.000 sản phẩm: 47 ms so
        // với 157 ms); giá trị phổ biến chênh 1 ms. PostgreSQL coi hai cách như nhau.
        all.with(variant.in_sub(rows))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_tham_so() {
        let one = |code: &str, values: &[&str]| Asked {
            code: code.to_owned(),
            values: values.iter().map(|value| (*value).to_owned()).collect(),
        };
        assert_eq!(parse(None).unwrap(), []);
        assert_eq!(parse(Some(" ; ")).unwrap(), []);
        assert_eq!(
            parse(Some("mau:xanh, do,do;nang:2..5")).unwrap(),
            [one("mau", &["do", "xanh"]), one("nang", &["2..5"])]
        );
        for bad in ["mau", "mau:", "mau:do,,xanh", "mau:do;mau:xanh"] {
            assert!(parse(Some(bad)).is_err(), "{bad}");
        }
        let many: Vec<String> = (0..9).map(|n| format!("a{n}:x")).collect();
        assert!(parse(Some(&many.join(";"))).is_err());
        assert!(parse(Some(&many[..8].join(";"))).is_ok());
        assert!(parse(Some(&"a".repeat(RAW_MAX + 1))).is_err());
    }

    #[test]
    fn khoang_so() {
        let of = |text: &str| test(Kind::Number, &[text.to_owned()]);
        let number = |number: f64| Decimal::from_f64(number).unwrap();
        assert_eq!(of("2..5").unwrap(), Test::Between(number(2.0), number(5.0)));
        assert_eq!(of("-1.5..").unwrap(), Test::Between(number(-1.5), Decimal::MAX));
        assert_eq!(of("..5").unwrap(), Test::Between(Decimal::MIN, number(5.0)));
        assert_eq!(of("2.5").unwrap(), Test::Between(number(2.5), number(2.5)));
        for bad in ["a..b", "nan", "inf..", "1e300", "2...5"] {
            assert!(of(bad).is_err(), "{bad}");
        }
    }
}
