//! Nội dung nhãn mà catalog đã có cột riêng: MỘT nguồn. Đã khai lượng tịnh, hạn dùng, nơi bảo hành, mã vạch thì quy tắc nhãn (`rules/`)
//! coi như đã khai, trang công khai lấy chữ từ cột, và thuộc tính cùng mã (nếu người bán điền từ trước) không hiện nữa: hai con số khác
//! nhau cho cùng một thứ là khai sai. Chưa điền cột thì thuộc tính vẫn dùng được, cho thứ không viết được bằng số ("1 máy, 1 bộ sạc").

use std::collections::BTreeMap;

use uuid::Uuid;

use crate::codes;
use crate::products::{ProductFull, VariantFull};
use crate::rules::pack::Names;
use crate::variants_facts::{Facts, MASS};

/// Mã nội dung nhãn (`rules/pack/*.json`) có cột riêng.
const NET: &str = "dinh-luong";
/// Khối lượng của vàng: lượng tịnh, khi nó đo bằng khối lượng.
const WEIGHT: &str = "khoi-luong";
const SHELF_LIFE: &str = "han-dung";
const WARRANTY_PLACE: &str = "co-so-bao-hanh";
const BARCODE: &str = "ma-so-ma-vach";
#[cfg(test)]
pub(crate) const CODES: [&str; 5] = [NET, WEIGHT, SHELF_LIFE, WARRANTY_PLACE, BARCODE];

/// Nội dung `code` của `variant` đọc từ cột, theo ngôn ngữ (luôn có `vi`). `None`: chưa khai, hay mã không có cột.
pub(crate) fn stated(full: &ProductFull, variant: &VariantFull, code: &str) -> Option<Names> {
    let both = |words: &dyn Fn(&str) -> String| -> Names {
        BTreeMap::from(["vi", "en"].map(|locale| (locale.to_owned(), words(locale))))
    };
    let facts = Facts::of(&variant.row);
    match code {
        NET => facts.net.map(|net| both(&|locale| net.words(locale))),
        WEIGHT => {
            let net = facts.net.filter(|net| net.unit.base == MASS)?;
            Some(both(&|locale| net.words(locale)))
        }
        SHELF_LIFE => facts.shelf_life.map(|term| {
            BTreeMap::from([
                ("vi".to_owned(), format!("{} kể từ ngày sản xuất", term.words("vi"))),
                ("en".to_owned(), format!("{} from the date of manufacture", term.words("en"))),
            ])
        }),
        WARRANTY_PLACE => {
            let texts = &full.warranty.as_ref()?.texts;
            let places = texts.iter().filter(|(_, text)| !text.place.is_empty());
            let places: Names =
                places.map(|(locale, text)| (locale.clone(), text.place.clone())).collect();
            // Nhãn phải có tiếng Việt.
            places.contains_key("vi").then_some(places)
        }
        BARCODE => {
            let code = variant.row.barcode.as_ref().filter(|code| codes::is_gtin(code))?;
            Some(both(&|_| code.clone()))
        }
        _ => None,
    }
}

/// Mọi biến thể đang bật đã khai `code` bằng cột.
pub(crate) fn all_state(full: &ProductFull, code: &str) -> bool {
    let mut active = full.variants.iter().filter(|variant| variant.row.active).peekable();
    active.peek().is_some() && active.all(|variant| stated(full, variant, code).is_some())
}

/// Các dòng nhãn `code` đọc từ cột, của các biến thể đang bật; mọi biến thể nói như nhau thì một dòng chung (`None`).
pub(crate) fn lines(full: &ProductFull, code: &str) -> Vec<(Option<Uuid>, Names)> {
    let active = full.variants.iter().filter(|variant| variant.row.active);
    let found: Vec<_> =
        active.map(|variant| (variant.row.id, stated(full, variant, code))).collect();
    let first = found.first().and_then(|(_, words)| words.clone());
    if let Some(words) = first
        && found.iter().all(|(_, other)| other.as_ref() == Some(&words))
    {
        return vec![(None, words)];
    }
    found.into_iter().filter_map(|(id, words)| Some((Some(id), words?))).collect()
}

/// Giá trị thuộc tính `code` của `owner` (sản phẩm hay biến thể) đã có cột nói thay.
pub(crate) fn superseded(full: &ProductFull, owner: Uuid, code: &str) -> bool {
    if owner == full.product.id {
        return all_state(full, code);
    }
    let variant = full.variants.iter().find(|variant| variant.row.id == owner);
    variant.is_some_and(|variant| stated(full, variant, code).is_some())
}

/// Bỏ khỏi `full` các giá trị thuộc tính đã có cột nói thay: chỉ cho khối dùng để HIỆN, không bao giờ ghi lại.
pub(crate) fn drop_superseded(full: &mut ProductFull) {
    let values = std::mem::take(&mut full.attributes);
    let kept =
        values.into_iter().filter(|value| !superseded(full, value.row.owner_id, &value.row.code));
    let kept = kept.collect();
    full.attributes = kept;
}
