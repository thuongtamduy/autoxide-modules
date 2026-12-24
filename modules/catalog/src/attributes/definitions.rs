//! Định nghĩa thuộc tính. Luật nằm ở đây; `http.rs` và tool MCP chỉ gọi vào.
//!
//! Mã và kiểu không đổi được: giá trị của sản phẩm, địa chỉ lọc của website và tuỳ chọn cùng mã đều dựa vào chúng. Sai thì xoá đi tạo
//! lại, khi chưa sản phẩm nào dùng.

use std::collections::{BTreeMap, HashSet};

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{
    Col, Cond, Queries as _, TenantKey, TenantTx, count_distinct, is_unique_violation,
};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Change, Event, Outbox};
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::version;
use uuid::Uuid;

use super::entity::{Attribute, AttributeValue};
use super::events::{AttributeCreated, AttributeDeleted, AttributeSnapshot, AttributeUpdated};
use crate::categories::fail_if;
use crate::config::{Shop, Shops};
use crate::entity::Product;
use crate::options::{self, Names, OptionValue};
use crate::permissions::{CATALOG_MANAGE, CATALOG_READ};
use crate::scope;
use crate::versions;

/// Bằng trần của tuỳ chọn (`options.rs`): hai thứ cùng mã thì lọc chung.
const CODE_MAX: usize = 30;
const CHOICE_CODE_MAX: usize = 50;
const CHOICES_MAX: usize = 500;
/// Trần khối JSON các lựa chọn: bộ lọc công khai đọc khối này của tới 30 thuộc tính.
const CHOICES_JSON_MAX: usize = 64 * 1024;
const SORT_ORDER_MAX: i32 = 1_000_000;

/// "Không có cột chủ" cho `Principal::scope`.
const NO_OWNER: Option<Col<Attribute, Uuid>> = None;

/// Kiểu của thuộc tính.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Text,
    Number,
    Boolean,
    Date,
    Choice,
    Choices,
}

impl Kind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Kind::Text => "text",
            Kind::Number => "number",
            Kind::Boolean => "boolean",
            Kind::Date => "date",
            Kind::Choice => "choice",
            Kind::Choices => "choices",
        }
    }

    pub(crate) fn parse(kind: &str) -> Option<Kind> {
        [Kind::Text, Kind::Number, Kind::Boolean, Kind::Date, Kind::Choice, Kind::Choices]
            .into_iter()
            .find(|known| known.as_str() == kind)
    }

    pub(crate) fn has_choices(self) -> bool {
        matches!(self, Kind::Choice | Kind::Choices)
    }

    /// Website lọc được theo kiểu này: có tập giá trị hữu hạn hay có khoảng.
    fn can_filter(self) -> bool {
        self.has_choices() || matches!(self, Kind::Number | Kind::Boolean)
    }
}

/// Định nghĩa đã đọc JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttributeFull {
    pub row: Attribute,
    pub kind: Kind,
    pub names: Names,
    pub units: Names,
    pub choices: Vec<OptionValue>,
}

impl AttributeFull {
    pub(crate) fn read(row: Attribute) -> Result<Self, Error> {
        let kind = Kind::parse(&row.kind);
        Ok(AttributeFull {
            kind: kind.ok_or_else(|| Error::internal("unknown attribute kind"))?,
            names: options::from_json(&row.names)?,
            units: options::from_json(&row.units)?,
            choices: options::from_json(&row.choices)?,
            row,
        })
    }

    fn snapshot(&self) -> AttributeSnapshot {
        AttributeSnapshot {
            org_id: self.row.org_id,
            code: self.row.code.clone(),
            kind: self.row.kind.clone(),
            names: self.names.clone(),
            choices: self.choices.iter().map(|choice| choice.code.clone()).collect(),
            filterable: self.row.filterable,
            visible: self.row.visible,
            sort_order: self.row.sort_order,
        }
    }
}

/// Lựa chọn gửi lên: (mã, tên). Mã bỏ trống thì làm từ tên đầu tiên.
pub(crate) type ChoiceInput = (Option<String>, Names);

#[derive(Debug, Clone)]
pub(crate) struct NewAttribute {
    pub org_id: Option<Uuid>,
    pub code: Option<String>,
    pub kind: Kind,
    pub names: Names,
    pub units: Names,
    pub choices: Vec<ChoiceInput>,
    pub filterable: bool,
    pub visible: bool,
    pub sort_order: i32,
}

/// Thuộc tính mới đã kiểm: lệnh gửi lên, tên, đơn vị, lựa chọn, mã.
type Checked = (NewAttribute, Names, Names, Vec<OptionValue>, String);

#[derive(Debug, Clone, Default)]
pub(crate) struct AttributeEdits {
    /// Thay cả bộ tên.
    pub names: Option<Names>,
    pub units: Option<Names>,
    /// Thay cả danh sách, khớp theo mã.
    pub choices: Option<Vec<ChoiceInput>>,
    pub filterable: Option<bool>,
    pub visible: Option<bool>,
    pub sort_order: Option<i32>,
}

pub(crate) struct AttributeService {
    outbox: Outbox,
    shops: Shops,
}

impl AttributeService {
    pub(crate) fn new(outbox: Outbox, shops: Shops) -> Self {
        AttributeService { outbox, shops }
    }

    pub(crate) async fn create(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: NewAttribute,
    ) -> Result<AttributeFull, Error> {
        let mut problems = Vec::new();
        let names = options::check_names("names", input.names.clone(), &mut problems);
        let given = input.code.clone();
        let code = options::code("code", given, &names, CODE_MAX, &mut problems);
        let units = check_units(input.kind, input.units.clone(), &mut problems);
        let choices = check_choices(input.kind, input.choices.clone(), &mut problems);
        check_rest(input.kind, input.filterable, input.visible, input.sort_order, &mut problems);
        fail_if(problems)?;
        let shop = self.shops.of(tenant).await?;
        ensure_enabled(&shop, [&names, &units], &choices, None)?;
        let new = (input, names, units, choices, code);
        // Kẹt khoá với lệnh khác (job dọn thùng rác xoá cùng dòng giá trị) thì database huỷ một bên: chạy lại bên đó.
        let attempt = || self.create_once(tenant, principal, &new);
        tenant.db().write_with_retry(attempt).await
    }

    async fn create_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        new: &Checked,
    ) -> Result<AttributeFull, Error> {
        let (input, names, units, choices, code) = new.clone();
        let transaction = tenant.db().begin_write().await?;
        let org = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(&transaction, &CATALOG_MANAGE).await?.as_uuid(),
        };
        let now = Timestamp::now();
        let row = Attribute {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: org,
            code,
            kind: input.kind.as_str().to_owned(),
            names: options::to_json(&names)?,
            units: options::to_json(&units)?,
            choices: options::to_json(&choices)?,
            filterable: input.filterable,
            visible: input.visible,
            sort_order: input.sort_order,
            created_at: now,
            updated_at: now,
        };
        let created = AttributeFull { row, kind: input.kind, names, units, choices };
        principal.require_write_at(&transaction, &CATALOG_MANAGE, scope::target(org)).await?;
        // Nút trên đã có mã này thì dùng của nút trên. Trùng ngay trong nút thì index duy nhất quyết.
        let units = scope::chain(&transaction, tenant, org).await?;
        let above = transaction
            .find::<Attribute>()
            .filter(Attribute::CODE.eq(created.row.code.clone()))
            .filter(Attribute::ORG_ID.is_in(units));
        if above.exists().await? {
            return Err(code_taken(&created.row.code));
        }
        transaction.insert(created.row.clone()).exec().await.map_err(|error| {
            if is_unique_violation(&error) { code_taken(&created.row.code) } else { error }
        })?;
        let event = AttributeCreated(Change::created(created.snapshot()));
        self.record(&transaction, tenant, principal, created.row.id, &event).await?;
        transaction.commit().await?;
        Ok(created)
    }

    /// Một trang thuộc tính theo thứ tự hiển thị. `usable_in`: mọi thuộc tính sản phẩm ở nút đó đặt được (của nút và các nút trên); cần
    /// đọc được nút đó, không cần đọc được nút trên.
    pub(crate) async fn list(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        usable_in: Option<Uuid>,
        page: &PageRequest,
    ) -> Result<Page<AttributeFull>, Error> {
        let read = tenant.db().read();
        let scope: Cond<Attribute> = match usable_in {
            None => principal.scope(&CATALOG_READ, Attribute::ORG_ID, NO_OWNER)?,
            Some(org) => {
                principal.require_at(&read, &CATALOG_READ, scope::target(org)).await?;
                Attribute::ORG_ID.is_in(scope::chain(&read, tenant, org).await?)
            }
        };
        let find = read.find::<Attribute>().filter(scope);
        let page =
            find.page_by(Attribute::SORT_ORDER, |row| row.sort_order, Attribute::ID, page).await?;
        let data: Result<Vec<AttributeFull>, Error> =
            page.data.into_iter().map(AttributeFull::read).collect();
        Ok(Page { data: data?, pagination: page.pagination })
    }

    pub(crate) async fn get(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<AttributeFull, Error> {
        let read = tenant.db().read();
        let found = read.find::<Attribute>().filter(Attribute::ID.eq(id)).one().await?;
        let row = found.ok_or_else(|| not_found(id))?;
        scope::read(principal, &read, row.org_id, || not_found(id)).await?;
        AttributeFull::read(row)
    }

    pub(crate) async fn update(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        edits: AttributeEdits,
        expected: Option<Timestamp>,
    ) -> Result<AttributeFull, Error> {
        let shop = self.shops.of(tenant).await?;
        let attempt = || self.update_once(tenant, principal, &shop, id, edits.clone(), expected);
        tenant.db().write_with_retry(attempt).await
    }

    async fn update_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        shop: &Shop,
        id: Uuid,
        edits: AttributeEdits,
        expected: Option<Timestamp>,
    ) -> Result<AttributeFull, Error> {
        let transaction = tenant.db().begin_write().await?;
        let before = lock_for_write(&transaction, principal, id, expected).await?;
        let mut after = before.clone();
        let mut problems = Vec::new();
        if let Some(names) = edits.names {
            after.names = options::check_names("names", names, &mut problems);
        }
        if let Some(units) = edits.units {
            after.units = check_units(before.kind, units, &mut problems);
        }
        if let Some(choices) = edits.choices {
            after.choices = check_choices(before.kind, choices, &mut problems);
        }
        let row = &mut after.row;
        row.filterable = edits.filterable.unwrap_or(row.filterable);
        row.visible = edits.visible.unwrap_or(row.visible);
        row.sort_order = edits.sort_order.unwrap_or(row.sort_order);
        check_rest(before.kind, row.filterable, row.visible, row.sort_order, &mut problems);
        fail_if(problems)?;
        ensure_enabled(shop, [&after.names, &after.units], &after.choices, Some(&before))?;
        let kept: HashSet<&str> = after.choices.iter().map(|choice| choice.code.as_str()).collect();
        let removed = before.choices.iter().map(|choice| choice.code.as_str());
        // Tên tiếng Việt của lựa chọn là nội dung nhãn của hàng đang mang nó: bỏ tên cũng như bỏ lựa chọn.
        let named = |of: &[OptionValue], code: &str| {
            of.iter().any(|choice| choice.code == code && choice.names.contains_key("vi"))
        };
        let removed = removed.filter(|code| {
            !kept.contains(code) || (named(&before.choices, code) && !named(&after.choices, code))
        });
        let removed: Vec<&str> = removed.collect();
        ensure_unused(&transaction, id, &removed).await?;
        after.row.names = options::to_json(&after.names)?;
        after.row.units = options::to_json(&after.units)?;
        after.row.choices = options::to_json(&after.choices)?;
        if after == before {
            return Ok(before);
        }
        let row = after.row.clone();
        let update = transaction
            .update::<Attribute>()
            .set(Attribute::NAMES, row.names)
            .set(Attribute::UNITS, row.units)
            .set(Attribute::CHOICES, row.choices)
            .set(Attribute::FILTERABLE, row.filterable)
            .set(Attribute::VISIBLE, row.visible)
            .set(Attribute::SORT_ORDER, row.sort_order)
            .set(Attribute::UPDATED_AT, Timestamp::now())
            .filter(Attribute::ID.eq(id));
        after.row = update.returning().await?.into_iter().next().ok_or_else(version::changed)?;
        // Tên, đơn vị, lựa chọn hiện nguyên văn trên trang của mọi sản phẩm mang nó.
        versions::job::enqueue(&transaction, tenant, versions::job::Which::Attribute(id)).await?;
        let event = AttributeUpdated(Change::updated(before.snapshot(), after.snapshot()));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await?;
        Ok(after)
    }

    /// Xoá thuộc tính không còn sản phẩm nào dùng. Sản phẩm trong thùng rác thì chỉ mất giá trị đó.
    pub(crate) async fn delete(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let attempt = || self.delete_once(tenant, principal, id, expected);
        tenant.db().write_with_retry(attempt).await
    }

    async fn delete_once(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        expected: Option<Timestamp>,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        // Dòng thuộc tính bị khoá: lệnh đặt giá trị (khoá chia sẻ trên nó) phải chờ.
        let before = lock_for_write(&transaction, principal, id, expected).await?;
        let used = products_using(&transaction, id, Cond::all()).await?;
        if used > 0 {
            return Err(Error::conflict(
                "catalog.attribute_in_use",
                "{count} products still have a value of this attribute; remove it from them first.",
            )
            .with_param("count", used));
        }
        let values = transaction.delete::<AttributeValue>();
        values.filter(AttributeValue::ATTRIBUTE_ID.eq(id)).exec().await?;
        transaction.delete::<Attribute>().filter(Attribute::ID.eq(id)).exec().await?;
        let event = AttributeDeleted(Change::deleted(before.snapshot()));
        self.record(&transaction, tenant, principal, id, &event).await?;
        transaction.commit().await
    }

    async fn record<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = Some(format!("catalog.attribute:{id}"));
        self.outbox
            .record(transaction, tenant, modules_common::caller::actor(principal), subject, event)
            .await
    }
}

/// Khoá dòng thuộc tính, kiểm quyền quản lý ở nút của nó, rồi phiên bản.
async fn lock_for_write(
    transaction: &TenantTx,
    principal: &Principal,
    id: Uuid,
    expected: Option<Timestamp>,
) -> Result<AttributeFull, Error> {
    let find = transaction.find::<Attribute>().filter(Attribute::ID.eq(id));
    let row = find.for_update().one().await?.ok_or_else(|| not_found(id))?;
    scope::write(principal, transaction, &CATALOG_MANAGE, row.org_id, || not_found(id)).await?;
    if expected.is_some_and(|expected| expected != row.updated_at) {
        return Err(version::changed());
    }
    AttributeFull::read(row)
}

/// Số sản phẩm còn sống có giá trị của thuộc tính `id` khớp `values`.
async fn products_using(
    transaction: &TenantTx,
    id: Uuid,
    values: Cond<AttributeValue>,
) -> Result<i64, Error> {
    // Câu con chỉ thấy sản phẩm ngoài thùng rác.
    let live = transaction.sub(Product::ID);
    let find = transaction
        .find::<AttributeValue>()
        .filter(AttributeValue::ATTRIBUTE_ID.eq(id))
        .filter(AttributeValue::PRODUCT_ID.in_sub(live))
        .filter(values);
    let counted = find.select((count_distinct(AttributeValue::PRODUCT_ID),)).all().await?;
    Ok(counted.first().map_or(0, |(count,)| *count))
}

/// Không bỏ được lựa chọn còn sản phẩm mang. Sản phẩm trong thùng rác không tính: khôi phục thì lựa chọn đã bỏ không hiện nữa.
async fn ensure_unused(transaction: &TenantTx, id: Uuid, removed: &[&str]) -> Result<(), Error> {
    if removed.is_empty() {
        return Ok(());
    }
    // Giá trị là JSON `"gang"` hay `["gang","go"]`; mã chỉ có `a-z0-9-` nên tìm cả dấu nháy là đúng một mã.
    let any = removed.iter().fold(Cond::any(), |any, code| {
        any.with(AttributeValue::VALUE.contains_verbatim(&format!("\"{code}\"")))
    });
    let used = products_using(transaction, id, any).await?;
    if used == 0 {
        return Ok(());
    }
    Err(Error::conflict(
        "catalog.attribute_choice_in_use",
        "{count} products still have a choice you removed, or whose Vietnamese name you removed; change them first.",
    )
    .with_param("count", used))
}

fn check_units(kind: Kind, units: Names, problems: &mut Vec<FieldError>) -> Names {
    if units.is_empty() {
        return units;
    }
    if kind != Kind::Number {
        problems.push(FieldError::new("units", "not_allowed", "is only for the kind `number`"));
    }
    options::check_names("units", units, problems)
}

fn check_choices(
    kind: Kind,
    choices: Vec<ChoiceInput>,
    problems: &mut Vec<FieldError>,
) -> Vec<OptionValue> {
    if !kind.has_choices() {
        if !choices.is_empty() {
            problems.push(FieldError::new(
                "choices",
                "not_allowed",
                "is only for the kinds `choice` and `choices`",
            ));
        }
        return Vec::new();
    }
    if choices.len() > CHOICES_MAX {
        problems.push(
            FieldError::new("choices", "length", "must have at most {max} entries")
                .with_param("max", CHOICES_MAX),
        );
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let choices = choices.into_iter().map(|(given, names)| {
        let names = options::check_names("choices.names", names, problems);
        let code = options::code("choices.code", given, &names, CHOICE_CODE_MAX, problems);
        if !seen.insert(code.clone()) {
            problems.push(options::duplicate("choices.code"));
        }
        OptionValue { code, names }
    });
    let choices: Vec<OptionValue> = choices.collect();
    if serde_json::to_vec(&choices).is_ok_and(|json| json.len() > CHOICES_JSON_MAX) {
        problems.push(FieldError::new(
            "choices",
            "length",
            "are too large together; use fewer values, languages or shorter names",
        ));
    }
    choices
}

fn check_rest(
    kind: Kind,
    filterable: bool,
    visible: bool,
    sort_order: i32,
    problems: &mut Vec<FieldError>,
) {
    if filterable && !kind.can_filter() {
        problems.push(FieldError::new(
            "filterable",
            "not_allowed",
            "is not possible for the kinds `text` and `date`",
        ));
    }
    // Lọc được là lộ giá trị ra website: thuộc tính nội bộ thì không.
    if filterable && !visible {
        problems.push(FieldError::new(
            "filterable",
            "conflict",
            "needs `visible`: buyers can tell the values by filtering",
        ));
    }
    if !(0..=SORT_ORDER_MAX).contains(&sort_order) {
        problems.push(
            FieldError::new("sort_order", "range", "must be 0 to {sort_order_max}")
                .with_param("sort_order_max", SORT_ORDER_MAX),
        );
    }
}

/// Ngôn ngữ mới phải đang bật; ngôn ngữ thuộc tính đã có thì giữ được cả khi khách vừa tắt nó.
fn ensure_enabled(
    shop: &Shop,
    texts: [&Names; 2],
    choices: &[OptionValue],
    before: Option<&AttributeFull>,
) -> Result<(), Error> {
    fn locales<'a>(texts: [&'a Names; 2], choices: &'a [OptionValue]) -> HashSet<&'a String> {
        let names = texts.into_iter().chain(choices.iter().map(|choice| &choice.names));
        names.flat_map(BTreeMap::keys).collect()
    }
    let known =
        before.map(|old| locales([&old.names, &old.units], &old.choices)).unwrap_or_default();
    let given = locales(texts, choices);
    let refused = given.into_iter().find(|locale| !shop.allows(locale) && !known.contains(locale));
    refused.map_or(Ok(()), |locale| Err(shop.not_allowed(locale)))
}

fn code_taken(code: &str) -> Error {
    Error::conflict(
        "catalog.attribute_code_taken",
        "An attribute with the code `{code}` already exists in this unit or one above it.",
    )
    .with_param("code", code)
}

fn not_found(id: Uuid) -> Error {
    Error::not_found("catalog.attribute_not_found", "There is no attribute `{id}`.")
        .with_param("id", id)
}
