//! Bảo hành của sản phẩm: có hay không, thời hạn, tính từ lúc nào, và theo ngôn ngữ: nơi bảo hành, nội dung và cách làm, trường hợp không
//! bảo hành. Đúng các nội dung Luật Bảo vệ quyền lợi người tiêu dùng 19/2023/QH15 Điều 30 khoản 2 điểm a buộc công bố; trang công khai
//! hiện đủ (Điều 37 khoản 1 điểm h).
//!
//! Một phần của khối sản phẩm (cột `warranty`, JSON): sửa qua `ProductService::edit`, cùng phiên bản. Chưa khai khác với khai "không bảo
//! hành": chưa khai thì trang nói là chưa rõ.

use std::collections::BTreeMap;

use autoxide_kernel::error::{Error, FieldError};
use serde::{Deserialize, Serialize};

use crate::categories::{check_locales, fail_if};
use crate::config::Shop;
use crate::products::ProductFull;
use crate::text;
use crate::variants_facts::{Period, Term, TermInput};

pub(crate) const PLACE_MAX: usize = 500;
pub(crate) const TEXT_MAX: usize = 3_000;

/// Thời hạn tính từ lúc nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Start {
    Purchase,
    Delivery,
    Activation,
}

impl Start {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Start::Purchase => "purchase",
            Start::Delivery => "delivery",
            Start::Activation => "activation",
        }
    }

    pub(crate) fn parse(raw: &str) -> Option<Self> {
        [Start::Purchase, Start::Delivery, Start::Activation]
            .into_iter()
            .find(|one| one.as_str() == raw)
    }
}

/// Chữ ở một ngôn ngữ; trống khi không đặt.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WarrantyText {
    pub place: String,
    pub conditions: String,
    pub exclusions: String,
}

impl WarrantyText {
    fn is_empty(&self) -> bool {
        self.place.is_empty() && self.conditions.is_empty() && self.exclusions.is_empty()
    }
}

/// Bảo hành đã khai. `term` trống: khai rõ là không bảo hành.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Warranty {
    pub term: Option<(Term, Start)>,
    pub texts: BTreeMap<String, WarrantyText>,
}

/// Dạng lưu.
#[derive(Serialize, Deserialize)]
struct Stored {
    value: Option<i32>,
    unit: Option<String>,
    starts: Option<Start>,
    texts: BTreeMap<String, WarrantyText>,
}

impl Warranty {
    pub(crate) fn read(stored: Option<&str>) -> Result<Option<Warranty>, Error> {
        let Some(stored) = stored else { return Ok(None) };
        let stored: Stored = serde_json::from_str(stored).map_err(Error::internal)?;
        let unit = stored.unit.as_deref().and_then(Period::parse);
        let term = stored.value.zip(unit).zip(stored.starts);
        let term = term.map(|((value, unit), starts)| (Term { value, unit }, starts));
        Ok(Some(Warranty { term, texts: stored.texts }))
    }

    fn to_json(&self) -> Result<String, Error> {
        let stored = Stored {
            value: self.term.map(|(term, _)| term.value),
            unit: self.term.map(|(term, _)| term.unit.as_str().to_owned()),
            starts: self.term.map(|(_, starts)| starts),
            texts: self.texts.clone(),
        };
        serde_json::to_string(&stored).map_err(Error::internal)
    }

    /// Chữ cho người đọc `locale`: thiếu thì `fallback`, rồi ngôn ngữ đầu, như tên tuỳ chọn.
    pub(crate) fn text_in(&self, locale: &str, fallback: &str) -> Option<&WarrantyText> {
        let found = self.texts.get(locale).or_else(|| self.texts.get(fallback));
        found.or_else(|| self.texts.values().next())
    }
}

/// Chữ gửi lên ở một ngôn ngữ; `None`: giữ (khi sửa) hay để trống (khi thay).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct WarrantyTextInput {
    pub locale: String,
    pub place: Option<String>,
    pub conditions: Option<String>,
    pub exclusions: Option<String>,
}

/// Lệnh đổi bảo hành.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WarrantyEdit {
    /// Bỏ: trở lại chưa khai.
    Remove,
    /// Không bảo hành.
    NotCovered,
    Covered {
        /// Thay cả phần đang có; `false`: trường và ngôn ngữ không nêu thì giữ.
        replace: bool,
        /// `false` mà còn nêu thời hạn hay chữ là tự mâu thuẫn: bị từ chối.
        covered: bool,
        term: Option<TermInput>,
        starts: Option<String>,
        texts: Vec<WarrantyTextInput>,
    },
}

/// Bảo hành của `full` sau lệnh `edit`.
pub(crate) fn after(
    full: &ProductFull,
    shop: &Shop,
    edit: &WarrantyEdit,
) -> Result<Option<Warranty>, Error> {
    let (replace, covered, term, starts, given) = match edit {
        WarrantyEdit::Remove => return Ok(None),
        WarrantyEdit::NotCovered => {
            return Ok(Some(Warranty { term: None, texts: BTreeMap::new() }));
        }
        WarrantyEdit::Covered { replace, covered, term, starts, texts } => {
            (*replace, *covered, term, starts, texts)
        }
    };
    let current = full.warranty.as_ref();
    let base = current.filter(|_| !replace);
    let mut problems = Vec::new();
    if !covered {
        problems.push(FieldError::new(
            "warranty.covered",
            "contradiction",
            "there is no warranty, so send neither a term nor texts",
        ));
    }
    let known = base.and_then(|base| base.term);
    let term = match term {
        Some(term) => Term::check("warranty.term", term, &mut problems),
        None => {
            if known.is_none() {
                problems.push(FieldError::new(
                    "warranty.term",
                    "required",
                    "is required: how long the warranty lasts",
                ));
            }
            known.map(|(term, _)| term)
        }
    };
    let starts = match starts.as_deref() {
        Some(raw) => {
            let starts = Start::parse(raw);
            if starts.is_none() {
                problems.push(FieldError::new(
                    "warranty.starts",
                    "one_of",
                    "must be `purchase`, `delivery` or `activation`",
                ));
            }
            starts
        }
        None => Some(known.map_or(Start::Delivery, |(_, starts)| starts)),
    };
    let locales = check_locales(given.iter().map(|text| text.locale.as_str()), &mut problems);
    let mut texts = base.map(|base| base.texts.clone()).unwrap_or_default();
    for (input, locale) in given.iter().zip(locales) {
        let text = texts.entry(locale).or_default();
        if let Some(place) = &input.place {
            text.place = text::paragraphs("warranty.place", place, PLACE_MAX, &mut problems);
        }
        if let Some(given) = &input.conditions {
            text.conditions =
                text::paragraphs("warranty.conditions", given, TEXT_MAX, &mut problems);
        }
        if let Some(given) = &input.exclusions {
            text.exclusions =
                text::paragraphs("warranty.exclusions", given, TEXT_MAX, &mut problems);
        }
    }
    fail_if(problems)?;
    texts.retain(|_, text| !text.is_empty());
    // Ngôn ngữ đã có thì sửa được cả khi khách vừa tắt nó.
    let had = |locale: &String| current.is_some_and(|one| one.texts.contains_key(locale));
    if let Some(refused) = texts.keys().find(|locale| !shop.allows(locale) && !had(locale)) {
        return Err(shop.not_allowed(refused));
    }
    Ok(Some(Warranty { term: term.zip(starts), texts }))
}

/// Làm `edit` trên `full`; ghi khi `ProductService::save` ghi dòng sản phẩm.
pub(crate) fn change(
    full: &mut ProductFull,
    shop: &Shop,
    edit: &WarrantyEdit,
) -> Result<(), Error> {
    let after = after(full, shop, edit)?;
    if after != full.warranty {
        full.product.warranty = after.as_ref().map(Warranty::to_json).transpose()?;
        full.warranty = after;
    }
    Ok(())
}
