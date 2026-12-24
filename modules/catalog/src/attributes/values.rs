//! Giá trị thuộc tính của sản phẩm và biến thể: kiểm theo kiểu, đọc theo lô, ghi trong transaction đã khoá dòng sản phẩm
//! (`ProductService::edit`).
//!
//! Lưu JSON đã chuẩn hoá: chữ `{"vi": "…"}`, số `2.5`, đúng / sai `true`, ngày `"2026-01-31"`, một lựa chọn `"gang"`, nhiều lựa chọn
//! `["gang", "go"]` (theo thứ tự lựa chọn đã khai).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use autoxide_kernel::db::{AcceptedBy, Queries, Tenant, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::Change;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Date;
use serde_json::Value;
use uuid::Uuid;

use super::definitions::{AttributeFull, Kind};
use super::entity::{Attribute, AttributeValue};
use super::events::{AttributeValueSnapshot, AttributeValuesChanged, AttributeValuesSnapshot};
use crate::categories::fail_if;
use crate::config::{Shop, canonical, is_locale};
use crate::options::{Names, OptionValue};
use crate::products::ProductFull;
use crate::{scope, text};

/// Số thuộc tính tối đa một sản phẩm hay biến thể có, cũng là số gửi một lần.
const VALUES_MAX: usize = 100;
/// Số lựa chọn tối đa của một giá trị nhiều lựa chọn.
const CHOSEN_MAX: usize = 50;
const TEXT_MAX: usize = 2000;
/// Trần chữ của mọi giá trị của một sản phẩm, gồm cả biến thể: một khối sản phẩm luôn đọc nguyên vẹn.
const TOTAL_MAX: usize = 256 * 1024;

/// Số thập phân đúng tới 6 chữ số lẻ, giữ bằng số nguyên phần triệu. Giới hạn 9 chữ số phần nguyên: 15 chữ số thì JSON (số thực 64 bit)
/// giữ đúng.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Decimal(i64);

const MILLION: f64 = 1_000_000.0;
const OFFSET: i64 = 1_000_000_000_000_000;

impl Decimal {
    pub(crate) const MIN: Decimal = Decimal(1 - OFFSET);
    pub(crate) const MAX: Decimal = Decimal(OFFSET - 1);

    /// `None`: quá lớn, không phải số, hay nhiều hơn 6 chữ số lẻ.
    pub(crate) fn from_f64(number: f64) -> Option<Decimal> {
        let scaled = (number * MILLION).round();
        // Trong khoảng này `f64` giữ đúng mọi số nguyên nên phép đổi `as` không mất gì.
        if scaled.is_nan() || scaled.abs() >= OFFSET as f64 {
            return None;
        }
        let decimal = Decimal(scaled as i64);
        (decimal.to_f64() == number).then_some(decimal)
    }

    pub(crate) fn to_f64(self) -> f64 {
        self.0 as f64 / MILLION
    }

    /// Số JSON gọn: `3`, không phải `3.0`.
    pub(crate) fn to_json(self) -> Value {
        if self.0 % 1_000_000 == 0 {
            Value::from(self.0 / 1_000_000)
        } else {
            Value::from(self.to_f64())
        }
    }

    /// Luôn 16 chữ số, so theo chữ cũng ra thứ tự của số: chỉ mục lọc giữ một cột cho mọi kiểu.
    pub(crate) fn key(self) -> String {
        format!("{:016}", self.0 + OFFSET)
    }

    /// Ngược của [`key`](Self::key); chữ khác (tuỳ chọn trùng mã với một thuộc tính số) thì `None`.
    pub(crate) fn from_key(key: &str) -> Option<Decimal> {
        (key.len() == 16)
            .then(|| key.parse::<i64>().ok())
            .flatten()
            .map(|raw| Decimal(raw - OFFSET))
    }
}

/// Giá trị đã đọc.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ValueFull {
    pub row: AttributeValue,
    pub kind: Kind,
    pub value: Value,
    /// `false`: định nghĩa không còn ở khách này (ở lại khách cũ sau khi tách). Giá trị không hiện ở đâu nhưng vẫn giữ, vẫn vào chỉ mục lọc:
    /// gộp về là dùng lại được.
    pub known: bool,
    /// Lựa chọn đã chọn có tên tiếng Việt; kiểu khác thì luôn `true`.
    pub named: bool,
}

// `ProductFull` cần `Eq`, mà `serde_json::Value` chỉ có `PartialEq` vì số thực NaN khác chính nó. JSON không có NaN nên hai giá trị luôn
// so được.
impl Eq for ValueFull {}

/// Đổi giá trị thuộc tính của một sản phẩm, hay của một biến thể.
#[derive(Debug, Clone)]
pub(crate) struct AttributeChanges {
    /// `None`: giá trị chung của sản phẩm.
    pub variant_id: Option<Uuid>,
    /// Theo ID hay mã thuộc tính; `null` là bỏ. Thuộc tính không nêu thì giữ.
    pub values: BTreeMap<String, Value>,
}

/// Giá trị thuộc tính của các sản phẩm `ids`, theo sản phẩm, sắp theo mã. Hai truy vấn.
pub(crate) async fn of_products<D: Queries + Sync>(
    db: &D,
    ids: Vec<Uuid>,
) -> Result<HashMap<Uuid, Vec<ValueFull>>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let find = db.find::<AttributeValue>().filter(AttributeValue::PRODUCT_ID.is_in(ids));
    let rows = find.all().await?;
    let mut grouped: HashMap<Uuid, Vec<ValueFull>> = HashMap::new();
    if rows.is_empty() {
        return Ok(grouped);
    }
    let used: BTreeSet<Uuid> = rows.iter().map(|row| row.attribute_id).collect();
    let find = db.find::<Attribute>().filter(Attribute::ID.is_in(used));
    let known = find.select((Attribute::ID, Attribute::CHOICES)).all().await?;
    let mut choices: HashMap<Uuid, Vec<OptionValue>> = HashMap::new();
    for (id, raw) in known {
        choices.insert(id, crate::options::from_json(&raw)?);
    }
    for row in rows {
        let kind = Kind::parse(&row.kind);
        let kind = kind.ok_or_else(|| Error::internal("unknown attribute kind"))?;
        let value = crate::options::from_json(&row.value)?;
        let choices = choices.get(&row.attribute_id);
        let named = choices.is_none_or(|choices| in_vietnamese(kind, &value, choices));
        let full = ValueFull { kind, value, known: choices.is_some(), named, row };
        grouped.entry(full.row.product_id).or_default().push(full);
    }
    for values in grouped.values_mut() {
        sort(values);
    }
    Ok(grouped)
}

/// Người mua đọc được giá trị bằng tiếng Việt: ít nhất một lựa chọn đã chọn có tên tiếng Việt.
fn in_vietnamese(kind: Kind, value: &Value, choices: &[OptionValue]) -> bool {
    let chosen = |code: &Value| {
        let mut all = choices.iter().filter(|choice| code.as_str() == Some(choice.code.as_str()));
        all.any(|choice| choice.names.get("vi").is_some_and(|name| !name.trim().is_empty()))
    };
    match kind {
        Kind::Choice => chosen(value),
        Kind::Choices => value.as_array().is_some_and(|codes| codes.iter().any(chosen)),
        _ => true,
    }
}

/// Giữ khoá chia sẻ các thuộc tính mà `full` có giá trị rồi đọc lại giá trị. Cho lệnh đưa sản phẩm ra khỏi thùng rác: tới lúc đó sản phẩm
/// không giữ thuộc tính nào, nên lệnh xoá thuộc tính chạy cùng lúc có thể vừa xoá giá trị đã đọc.
pub(crate) async fn lock_and_reload(
    transaction: &TenantTx,
    full: &mut ProductFull,
) -> Result<(), Error> {
    if full.attributes.is_empty() {
        return Ok(());
    }
    let used: BTreeSet<Uuid> = full.attributes.iter().map(|one| one.row.attribute_id).collect();
    let find = transaction.find::<Attribute>().filter(Attribute::ID.is_in(used));
    find.order_asc(Attribute::ID).for_share().all().await?;
    let id = full.product.id;
    full.attributes = of_products(transaction, vec![id]).await?.remove(&id).unwrap_or_default();
    Ok(())
}

fn sort(values: &mut [ValueFull]) {
    values.sort_by(|a, b| (&a.row.code, a.row.id).cmp(&(&b.row.code, b.row.id)));
}

/// Ghi `changes` vào sản phẩm `full` (dòng sản phẩm đang bị khoá). `None`: không đổi gì.
pub(crate) async fn change(
    transaction: &TenantTx,
    tenant: &TenantContext,
    shop: &Shop,
    full: &mut ProductFull,
    changes: AttributeChanges,
) -> Result<Option<AttributeValuesChanged>, Error> {
    let owner_id = changes.variant_id.unwrap_or(full.product.id);
    if changes.values.len() > VALUES_MAX {
        return Err(Error::validation(vec![too_many()]));
    }
    let attributes = named(transaction, tenant, full, changes.values.keys()).await?;
    let mut problems = Vec::new();
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut refused_locale = None;
    let mut seen = Vec::new();
    for (key, given) in &changes.values {
        let field = format!("values.{key}");
        let Some(attribute) = attributes.get(key) else {
            problems.push(FieldError::new(
                field,
                "not_found",
                "names an attribute this product cannot have",
            ));
            continue;
        };
        // Cùng một thuộc tính nêu bằng cả ID lẫn mã.
        if seen.contains(&attribute.row.id) {
            problems.push(FieldError::new(field, "duplicate", "is used twice"));
            continue;
        }
        seen.push(attribute.row.id);
        let old = full
            .attributes
            .iter()
            .find(|one| one.row.owner_id == owner_id && one.row.attribute_id == attribute.row.id);
        let value = if given.is_null() {
            None
        } else {
            match check(attribute, given, &field) {
                Ok(value) => Some(value),
                Err(problem) => {
                    problems.push(problem);
                    continue;
                }
            }
        };
        if value.as_ref() == old.map(|old| &old.value) {
            continue;
        }
        if attribute.kind == Kind::Text {
            let known = |locale: &String| old.is_some_and(|old| old.value.get(locale).is_some());
            let locales = value.iter().filter_map(Value::as_object).flat_map(|texts| texts.keys());
            let mut refused = locales.filter(|locale| !shop.allows(locale) && !known(locale));
            refused_locale = refused_locale.or(refused.next().cloned());
        }
        before.extend(old.cloned());
        if let Some(value) = value {
            let row = AttributeValue {
                id: old.map_or_else(Uuid::now_v7, |old| old.row.id),
                tenant_id: full.product.tenant_id,
                product_id: full.product.id,
                owner_id,
                attribute_id: attribute.row.id,
                code: attribute.row.code.clone(),
                kind: attribute.row.kind.clone(),
                value: value.to_string(),
            };
            let named = in_vietnamese(attribute.kind, &value, &attribute.choices);
            after.push(ValueFull { row, kind: attribute.kind, value, known: true, named });
        }
    }
    fail_if(problems)?;
    if let Some(locale) = refused_locale {
        return Err(shop.not_allowed(&locale));
    }
    if before.is_empty() && after.is_empty() {
        return Ok(None);
    }
    let gone: Vec<Uuid> = before.iter().map(|one| one.row.id).collect();
    full.attributes.retain(|one| !gone.contains(&one.row.id));
    full.attributes.extend(after.iter().cloned());
    sort(&mut full.attributes);
    // Giá trị của thuộc tính ở lại khách cũ không ai thấy, không ai gỡ được: không tính vào trần.
    let shown = || full.attributes.iter().filter(|one| one.known);
    let of_owner = shown().filter(|one| one.row.owner_id == owner_id).count();
    if of_owner > VALUES_MAX {
        return Err(Error::validation(vec![too_many()]));
    }
    if shown().map(|one| one.row.value.len()).sum::<usize>() > TOTAL_MAX {
        return Err(Error::validation(vec![FieldError::new(
            "values",
            "length",
            "are too large together with the other values of the product; use shorter texts",
        )]));
    }
    if !gone.is_empty() {
        let delete = transaction.delete::<AttributeValue>();
        delete.filter(AttributeValue::ID.is_in(gone)).exec().await?;
    }
    if !after.is_empty() {
        let rows = after.iter().map(|one| one.row.clone());
        transaction.insert_many(rows).exec().await?;
    }
    let tell = |values: &[ValueFull]| AttributeValuesSnapshot {
        org_id: full.product.org_id,
        product_id: full.product.id,
        variant_id: changes.variant_id,
        values: values.iter().map(snapshot).collect(),
    };
    Ok(Some(AttributeValuesChanged(Change::updated(tell(&before), tell(&after)))))
}

/// Xoá giá trị riêng của biến thể vừa bị xoá khỏi sản phẩm.
pub(crate) async fn drop_variant(
    transaction: &TenantTx,
    full: &mut ProductFull,
    variant_id: Uuid,
) -> Result<(), Error> {
    full.attributes.retain(|one| one.row.owner_id != variant_id);
    transaction
        .delete::<AttributeValue>()
        .filter(AttributeValue::PRODUCT_ID.eq(full.product.id))
        .filter(AttributeValue::OWNER_ID.eq(variant_id))
        .exec()
        .await?;
    Ok(())
}

fn snapshot(full: &ValueFull) -> AttributeValueSnapshot {
    AttributeValueSnapshot {
        attribute_id: full.row.attribute_id,
        code: full.row.code.clone(),
        value: (full.kind != Kind::Text).then(|| full.value.clone()),
    }
}

fn too_many() -> FieldError {
    FieldError::new("values", "length", "must have at most {max} entries")
        .with_param("max", VALUES_MAX)
}

/// Thuộc tính mà các khoá `keys` (ID hay mã) nêu, sản phẩm `full` dùng được: của nút nó hay nút trên. Giữ khoá chia sẻ, theo thứ tự ID, để
/// thuộc tính không bị xoá, lựa chọn không bị bỏ giữa chừng.
async fn named(
    transaction: &TenantTx,
    tenant: &TenantContext,
    full: &ProductFull,
    keys: impl Iterator<Item = &String>,
) -> Result<HashMap<String, AttributeFull>, Error> {
    // Mã dài tối đa 30 ký tự nên không bao giờ đọc nhầm thành UUID.
    let keys: Vec<(String, Option<Uuid>)> =
        keys.map(|key| (key.clone(), Uuid::try_parse(key).ok())).collect();
    let ids: Vec<Uuid> = keys.iter().filter_map(|(_, id)| *id).collect();
    let codes: Vec<String> =
        keys.iter().filter(|(_, id)| id.is_none()).map(|(key, _)| key.clone()).collect();
    // Gần trước: hai nút trên cùng khai một mã (sau khi gộp khách) thì mã chỉ thuộc tính của nút gần nhất.
    let units = scope::chain(transaction, tenant, full.product.org_id).await?;
    let find = transaction.find::<Attribute>().filter(Attribute::ORG_ID.is_in(units.clone()));
    let either = autoxide_kernel::db::Cond::any()
        .with(Attribute::ID.is_in(ids))
        .with(Attribute::CODE.is_in(codes));
    let rows = find.filter(either).order_asc(Attribute::ID).for_share().all().await?;
    let mut found: Vec<AttributeFull> =
        rows.into_iter().map(AttributeFull::read).collect::<Result<_, _>>()?;
    found.sort_by_key(|one| units.iter().position(|unit| *unit == one.row.org_id));
    let of_key = |(key, id): (String, Option<Uuid>)| {
        let found = found.iter().find(|one| match id {
            Some(id) => one.row.id == id,
            None => one.row.code == key,
        });
        found.map(|found| (key, found.clone()))
    };
    Ok(keys.into_iter().filter_map(of_key).collect())
}

/// Giá trị gửi lên, về dạng chuẩn của kiểu.
fn check(attribute: &AttributeFull, given: &Value, field: &str) -> Result<Value, FieldError> {
    let known = |code: &str| attribute.choices.iter().any(|choice| choice.code == code);
    let not_a_choice =
        || FieldError::new(field, "not_found", "must be a choice of the attribute, by its code");
    match attribute.kind {
        Kind::Text => check_text(given, field),
        Kind::Number => {
            let number = given.as_f64().and_then(Decimal::from_f64);
            number.map(Decimal::to_json).ok_or_else(|| {
                FieldError::new(
                    field,
                    "invalid",
                    "must be a number below 1000000000 with at most 6 decimal places",
                )
            })
        }
        Kind::Boolean => given
            .as_bool()
            .map(Value::from)
            .ok_or_else(|| FieldError::new(field, "invalid", "must be `true` or `false`")),
        Kind::Date => {
            let date = given.as_str().and_then(|text| Date::parse_from_str(text, "%Y-%m-%d").ok());
            let date = date.filter(|date| (1..=9999).contains(&date.year()));
            date.map(|date| Value::from(date.to_string())).ok_or_else(|| {
                FieldError::new(field, "invalid", "must be a date such as `2026-01-31`")
            })
        }
        Kind::Choice => {
            let code = given.as_str().filter(|code| known(code)).ok_or_else(not_a_choice)?;
            Ok(Value::from(code))
        }
        Kind::Choices => {
            let codes: Option<Vec<&str>> =
                given.as_array().and_then(|codes| codes.iter().map(Value::as_str).collect());
            let codes = codes.filter(|codes| (1..=CHOSEN_MAX).contains(&codes.len()));
            let codes = codes.ok_or_else(|| {
                FieldError::new(field, "length", "must be a list of 1 to {max} choices")
                    .with_param("max", CHOSEN_MAX)
            })?;
            if !codes.iter().all(|code| known(code)) {
                return Err(not_a_choice());
            }
            // Theo thứ tự lựa chọn đã khai; nêu hai lần thì tính một.
            let chosen = attribute.choices.iter().map(|choice| choice.code.as_str());
            Ok(chosen.filter(|code| codes.contains(code)).map(Value::from).collect())
        }
    }
}

fn check_text(given: &Value, field: &str) -> Result<Value, FieldError> {
    let shape = || {
        FieldError::new(field, "invalid", "must be texts by language, such as `{\"vi\": \"…\"}`")
    };
    let texts = given.as_object().filter(|texts| !texts.is_empty()).ok_or_else(shape)?;
    let mut checked = Names::new();
    let mut problems = Vec::new();
    for (locale, given) in texts {
        let locale = canonical(locale);
        if !is_locale(&locale) {
            problems.push(FieldError::new(
                field,
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
        }
        // `VI` và `vi` là một ngôn ngữ: nhận cả hai là mất một chữ mà không báo.
        if checked.contains_key(&locale) {
            problems.push(FieldError::new(field, "duplicate", "lists the same language twice"));
        }
        let given = given.as_str().ok_or_else(shape)?;
        let given = text::paragraphs("values", given, TEXT_MAX, &mut problems);
        if given.is_empty() {
            problems.push(FieldError::new(
                field,
                "required",
                "must not be empty: leave the language out, or send `null` to remove the value",
            ));
        }
        checked.insert(locale, given);
    }
    if let Some(mut problem) = problems.into_iter().next() {
        problem.field = field.to_owned();
        return Err(problem);
    }
    Ok(checked.into_iter().map(|(locale, text)| (locale, Value::from(text))).collect())
}
