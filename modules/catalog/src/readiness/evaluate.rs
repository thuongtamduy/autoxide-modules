//! Hàm thuần: một sản phẩm còn thiếu gì so với các quy tắc áp dụng, và thiếu TỪ NGÀY nào. MỘT chỗ xét cho mọi nơi hỏi: mở bán, sửa
//! hàng đang bán, "vì sao chưa bán được", job đầu ngày, trang công khai.

use autoxide_kernel::error::FieldError;
use autoxide_kernel::time::Date;
use uuid::Uuid;

use crate::attributes::definitions::Kind;
use crate::attributes::values::ValueFull;
use crate::documents::entity::Document;
use crate::products::{ProductFull, VariantFull};
use crate::rules::applied::{Conditions, Duty};
use crate::rules::pack::Require;
use crate::variants_label;

/// Thiếu kiểu gì.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Flaw {
    /// Bị cấm bán.
    Banned,
    /// Đã từng có, nay hết hạn hay đã thôi dùng.
    Expired,
    /// Có rồi nhưng chưa một người nào xác nhận.
    Unconfirmed,
    /// Chưa có.
    Missing,
}

impl Flaw {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Flaw::Banned => "prohibited",
            Flaw::Expired => "expired",
            Flaw::Unconfirmed => "unconfirmed",
            Flaw::Missing => "required",
        }
    }
}

/// Một thứ còn thiếu. Nhiều quy tắc cùng đòi một thứ thì gộp làm một, giữ đủ các căn cứ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Problem {
    /// Thứ còn thiếu, ổn định qua các ngày: `attributes.xuat-xu`, `documents.<loại>`, `category_ids`, `sale`.
    pub key: String,
    pub flaw: Flaw,
    /// Từ ngày này nó cản việc bán; không sau ngày xét tới.
    pub from: Date,
    /// Số biến thể đang bật bị thiếu; 1 khi không tính theo biến thể.
    pub count: usize,
    pub duties: Vec<Duty>,
}

impl Problem {
    /// Báo trước được bao lâu thì đã báo rồi: cấm bán và giấy hết hạn thì ngừng đúng ngày. Còn lại (thiếu thông tin chưa từng có) thì hàng
    /// đang bán có thời gian bổ sung nếu máy chủ đặt (`readiness::check`).
    pub(crate) fn at_once(&self) -> bool {
        matches!(self.flaw, Flaw::Banned | Flaw::Expired)
    }

    /// Lỗi của lệnh bị từ chối. Trường + mã là danh tính của điều kiện (`Missing::worse_than`).
    pub(crate) fn as_field(&self) -> FieldError {
        let (key, code) = (self.key.clone(), self.code());
        let wanted = self.duties.first().map(|duty| &duty.require);
        // Mỗi câu một `FieldError::new`: câu phải là chữ viết thẳng thì mới có bản dịch.
        let error = match (wanted, self.flaw) {
            (Some(Require::Attribute { .. }), _) => FieldError::new(
                key,
                code,
                "{count} active variants have no value of the attribute `{name}`, in Vietnamese when it is a text",
            ),
            (Some(Require::Document { .. }), Flaw::Expired) => FieldError::new(
                key,
                code,
                "the document `{name}` has expired or was withdrawn; add a new one",
            ),
            (Some(Require::Document { .. }), Flaw::Unconfirmed) => {
                FieldError::new(key, code, "a person must confirm the document `{name}`")
            }
            (Some(Require::Document { .. }), _) => {
                FieldError::new(key, code, "needs a document of the kind `{name}`")
            }
            (Some(Require::OneOf { groups }), _) if groups.is_empty() => FieldError::new(
                "category_ids",
                code,
                "none of its categories is in a label group; a person must choose the group of the category",
            ),
            (Some(Require::OneOf { .. }), _) => FieldError::new(
                "category_ids",
                code,
                "its category must also be in one of the groups {name}: which rules apply depends on it",
            ),
            (Some(Require::Picture), _) => {
                FieldError::new(key, code, "needs at least one picture of the product: {name}")
            }
            _ => FieldError::new("sale", code, "may not be sold: {name}"),
        };
        // `errors` không theo ngôn ngữ của người gọi được từng tham số: tên tiếng Việt, đủ ngôn ngữ ở `sale-readiness`.
        error.with_param("name", self.subject()).with_param("count", self.count)
    }

    /// Mã của lỗi: kiểu thiếu, riêng nhóm hàng thì nói rõ thiếu nhóm nào.
    pub(crate) fn code(&self) -> &'static str {
        match self.duties.first().map(|duty| &duty.require) {
            Some(Require::OneOf { groups }) if groups.is_empty() => "label_group",
            Some(Require::OneOf { .. }) => "subgroup",
            _ => self.flaw.as_str(),
        }
    }

    /// Mã của thứ bị thiếu, hay tên quy tắc cấm.
    fn subject(&self) -> String {
        let Some(duty) = self.duties.first() else { return String::new() };
        match &duty.require {
            Require::Attribute { .. } | Require::Document { .. } => {
                self.key.split_once('.').map_or_else(|| self.key.clone(), |(_, code)| code.into())
            }
            Require::OneOf { groups } => groups.join(", "),
            _ => duty.names.get("vi").cloned().unwrap_or_default(),
        }
    }
}

/// Mọi thứ cản `full` được bán trong khoảng từ hôm nay tới hết ngày `until`, sắp theo khoá.
pub(crate) fn problems(full: &ProductFull, conditions: &Conditions, until: Date) -> Vec<Problem> {
    let today = conditions.today;
    let mut found: Vec<Problem> = Vec::new();
    for duty in &conditions.duties {
        if duty.label && conditions.exemption.is_some() {
            continue;
        }
        let start = duty.from.max(today);
        // Không cản việc bán: người mua thấy (câu cảnh báo) hay `orders` kiểm lúc mua (tuổi, số lượng).
        let Some(key) = duty.key() else { continue };
        let lacking = match &duty.require {
            Require::Attribute { fields } => {
                let count = lacking(full, fields);
                (count > 0).then_some((Flaw::Missing, start, count))
            }
            Require::Document { kind, .. } => {
                let found = uncovered(&conditions.documents, kind, start, until);
                found.map(|(flaw, from)| (flaw, from, 1))
            }
            Require::OneOf { groups } => {
                let any = groups.iter().any(|code| conditions.groups.contains(code));
                (!any).then_some((Flaw::Missing, start, 1))
            }
            Require::Ban { .. } => Some((Flaw::Banned, start, 1)),
            Require::Picture => full.image_file_ids.is_empty().then_some((Flaw::Missing, start, 1)),
            Require::Statement { .. }
            | Require::MinAge { .. }
            | Require::AgeDeclaration
            | Require::NoCash
            | Require::MaxPerOrder { .. } => None,
        };
        let Some((flaw, from, count)) = lacking else { continue };
        if from > until || duty.to.is_some_and(|to| to < from) {
            continue;
        }
        match found.iter_mut().find(|one| one.key == key) {
            Some(same) => {
                if from < same.from {
                    (same.flaw, same.from) = (flaw, from);
                }
                same.duties.push(duty.clone());
            }
            None => found.push(Problem { key, flaw, from, count, duties: vec![duty.clone()] }),
        }
    }
    found.sort_by(|a, b| a.key.cmp(&b.key));
    found
}

/// Thứ mang khoá `key` (của [`Problem`]) đang bị đòi hôm nay, và sản phẩm có nó.
pub(crate) fn met(full: &ProductFull, conditions: &Conditions, key: &str) -> bool {
    let today = conditions.today;
    // Chưa thuộc nhóm nhãn nào: thôi bị đòi chính là đã được xếp nhóm.
    if key == key_of_groups(&[]) {
        return conditions.duties.iter().all(|duty| duty.key().as_deref() != Some(key));
    }
    let asked = conditions.duties.iter().any(|duty| {
        duty.key().as_deref() == Some(key)
            && duty.applies_on(today)
            && !(duty.label && conditions.exemption.is_some())
    });
    asked && !problems(full, conditions, today).iter().any(|problem| problem.key == key)
}

fn key_of_groups(groups: &[String]) -> String {
    format!("category_ids.{}", groups.join("|"))
}

impl Duty {
    /// Khoá của thứ nó đòi, như ở [`Problem::key`]. `None`: không cản việc bán.
    fn key(&self) -> Option<String> {
        match &self.require {
            Require::Attribute { fields } => Some(format!("attributes.{}", fields.join("|"))),
            Require::Document { kind, .. } => Some(format!("documents.{kind}")),
            Require::OneOf { groups } => Some(key_of_groups(groups)),
            Require::Ban { .. } => Some(format!("sale.{}", self.code)),
            Require::Picture => Some("images".to_owned()),
            Require::Statement { .. }
            | Require::MinAge { .. }
            | Require::AgeDeclaration
            | Require::NoCash
            | Require::MaxPerOrder { .. } => None,
        }
    }
}

/// Số biến thể đang bật không có giá trị nào của các thuộc tính `fields`, kể cả giá trị chung của sản phẩm.
fn lacking(full: &ProductFull, fields: &[String]) -> usize {
    let has = |owner: Uuid| {
        let mut own = full.attributes.iter().filter(|value| value.row.owner_id == owner);
        own.any(|value| fields.contains(&value.row.code) && says_something(value))
    };
    if has(full.product.id) {
        return 0;
    }
    let active = full.variants.iter().filter(|variant| variant.row.active);
    // Cột riêng nói thay thuộc tính (`variants_label.rs`).
    let stated = |variant: &VariantFull| {
        fields.iter().any(|code| variants_label::stated(full, variant, code).is_some())
    };
    let lacking = active.clone().filter(|one| !has(one.row.id) && !stated(one)).count();
    // Không biến thể nào đang bật: hỏi chính sản phẩm.
    if active.count() == 0 { 1 } else { lacking }
}

/// Giá trị đọc được và nói lên điều gì đó. Kiểu chữ phải có tiếng Việt (NĐ 37/2026/NĐ-CP Điều 42 khoản 1); đúng / sai thì không trả lời
/// được câu "xuất xứ ở đâu". Định nghĩa ở lại khách cũ sau khi tách (`known = false`) thì không ai thấy giá trị.
pub(crate) fn says_something(value: &ValueFull) -> bool {
    let filled = |text: &str| !text.trim().is_empty();
    value.known
        && match value.kind {
            Kind::Text => value.value.get("vi").and_then(|text| text.as_str()).is_some_and(filled),
            Kind::Boolean => false,
            Kind::Choice | Kind::Choices => value.named,
            Kind::Number | Kind::Date => true,
        }
}

/// Ngày đầu tiên trong `start..=until` không có giấy loại `kind` nào dùng được, và vì sao. `None`: đủ suốt khoảng đó.
fn uncovered(documents: &[Document], kind: &str, start: Date, until: Date) -> Option<(Flaw, Date)> {
    let of_kind = || documents.iter().filter(|document| document.kind == kind);
    let mut day = start;
    while day <= until {
        // Trong các giấy dùng được vào `day`, tờ dài hạn nhất; `None`: có tờ không ghi hạn.
        let lasts = of_kind().filter(|one| one.valid_on(day)).map(Document::last_day);
        let Some(longest) = lasts.reduce(|a, b| a.zip(b).map(|(a, b)| a.max(b))) else {
            let gone = |one: &Document| one.last_day().is_some_and(|last| last < day);
            let flaw = if of_kind().any(|one| one.confirmed_at.is_some() && gone(one)) {
                Flaw::Expired
            } else if of_kind().any(|one| one.confirmed_at.is_none()) {
                Flaw::Unconfirmed
            } else {
                Flaw::Missing
            };
            return Some((flaw, day));
        };
        // Có tờ không ghi hạn, hay lịch đã tận cùng: đủ.
        day = longest?.succ()?;
    }
    None
}
