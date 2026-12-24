//! Tuỳ chọn của sản phẩm (màu, cỡ…) và giá trị mỗi biến thể chọn. Lưu JSON ở `catalog_product.options` và
//! `catalog_variant.options`: luôn đọc và ghi nguyên khối, lọc theo giá trị là việc của phần thuộc tính (K1).
//!
//! `code` là khoá ổn định (biến thể trỏ tới nó), `names` là chữ hiển thị theo ngôn ngữ: đổi tên không đụng tới biến thể.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use autoxide_kernel::error::{Error, FieldError};
use serde::{Deserialize, Serialize};

use crate::config::{canonical, is_locale};
use crate::text;

pub(crate) const OPTIONS_MAX: usize = 3;
const VALUES_MAX: usize = 100;
const NAMES_MAX: usize = 20;
const NAME_MAX: usize = 100;
const OPTION_CODE_MAX: usize = 30;
const VALUE_CODE_MAX: usize = 50;
/// Trần cả khối JSON của một sản phẩm: danh sách công khai đọc nguyên khối này của mỗi sản phẩm. 3 tuỳ chọn, 100 giá trị, hai ngôn ngữ, tên
/// ngắn là khoảng 20 KB.
const JSON_MAX: usize = 32 * 1024;

/// Chữ theo ngôn ngữ: `{"vi": "Màu", "en": "Color"}`.
pub(crate) type Names = BTreeMap<String, String>;
/// Giá trị một biến thể chọn: mã tuỳ chọn → mã giá trị.
pub(crate) type Choice = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProductOption {
    pub code: String,
    pub names: Names,
    pub values: Vec<OptionValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OptionValue {
    pub code: String,
    pub names: Names,
}

/// Một tuỳ chọn gửi lên, chưa kiểm; giá trị là (mã, tên). Mã bỏ trống thì làm từ tên đầu tiên.
#[derive(Debug, Clone)]
pub(crate) struct OptionInput {
    pub code: Option<String>,
    pub names: Names,
    pub values: Vec<(Option<String>, Names)>,
}

pub(crate) fn check(
    inputs: Vec<OptionInput>,
    problems: &mut Vec<FieldError>,
) -> Vec<ProductOption> {
    if inputs.len() > OPTIONS_MAX {
        problems.push(
            FieldError::new("options", "length", "must have at most {options_max} options")
                .with_param("options_max", OPTIONS_MAX),
        );
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let options = inputs.into_iter().map(|input| {
        let names = check_names("options.names", input.names, problems);
        let code = code("options.code", input.code, &names, OPTION_CODE_MAX, problems);
        if !seen.insert(code.clone()) {
            problems.push(duplicate("options.code"));
        }
        if input.values.is_empty() || input.values.len() > VALUES_MAX {
            problems.push(
                FieldError::new("options.values", "length", "must have 1 to {values_max} values")
                    .with_param("values_max", VALUES_MAX),
            );
            return ProductOption { code, names, values: Vec::new() };
        }
        let mut seen = HashSet::new();
        let values = input.values.into_iter().map(|(given, names)| {
            let names = check_names("options.values.names", names, problems);
            let code = self::code("options.values.code", given, &names, VALUE_CODE_MAX, problems);
            if !seen.insert(code.clone()) {
                problems.push(duplicate("options.values.code"));
            }
            OptionValue { code, names }
        });
        let values = values.collect();
        ProductOption { code, names, values }
    });
    let options: Vec<ProductOption> = options.collect();
    if serde_json::to_vec(&options).is_ok_and(|json| json.len() > JSON_MAX) {
        problems.push(FieldError::new(
            "options",
            "length",
            "are too large together; use fewer values, languages or shorter names",
        ));
    }
    options
}

/// Mọi ngôn ngữ có tên trong `options`.
pub(crate) fn locales(options: &[ProductOption]) -> BTreeSet<&str> {
    let names = options.iter().flat_map(|option| {
        std::iter::once(&option.names).chain(option.values.iter().map(|value| &value.names))
    });
    names.flat_map(|names| names.keys().map(String::as_str)).collect()
}

pub(crate) fn duplicate(field: &'static str) -> FieldError {
    FieldError::new(field, "duplicate", "is used twice")
}

pub(crate) fn check_names(
    field: &'static str,
    names: Names,
    problems: &mut Vec<FieldError>,
) -> Names {
    if names.is_empty() || names.len() > NAMES_MAX {
        problems.push(
            FieldError::new(field, "length", "must have a name in 1 to {names_max} languages")
                .with_param("names_max", NAMES_MAX),
        );
        return Names::new();
    }
    let names = names.into_iter().map(|(locale, name)| {
        let locale = canonical(&locale);
        if !is_locale(&locale) {
            problems.push(FieldError::new(
                field,
                "format",
                "must be a language code such as `vi` or `en-US`",
            ));
        }
        (locale, text::line(field, &name, 1, NAME_MAX, problems))
    });
    names.collect()
}

pub(crate) fn code(
    field: &'static str,
    given: Option<String>,
    names: &Names,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let made = || {
        let mut slug = names.values().find_map(|name| text::slug_from(name)).unwrap_or_default();
        slug.truncate(max);
        slug.trim_end_matches('-').to_owned()
    };
    let code = given.unwrap_or_else(made);
    if code.len() > max || !text::is_slug(&code) {
        problems.push(
            FieldError::new(
                field,
                "format",
                "must be lower-case letters a-z and digits joined by single `-`, at most {code_max} characters",
            )
            .with_param("code_max", max),
        );
    }
    code
}

/// Giá trị một biến thể chọn: đúng một giá trị có thật cho mỗi tuỳ chọn của sản phẩm.
pub(crate) fn check_choice(
    options: &[ProductOption],
    choice: &Choice,
    problems: &mut Vec<FieldError>,
) {
    let known = |code: &String, value: &String| {
        let option = options.iter().find(|option| option.code == *code);
        option.is_some_and(|option| option.values.iter().any(|known| known.code == *value))
    };
    if choice.len() != options.len() || !choice.iter().all(|(code, value)| known(code, value)) {
        problems.push(FieldError::new(
            "variants.options",
            "invalid",
            "must name one value of every option of the product, by their codes",
        ));
    }
}

/// Khoá không trùng tổ hợp; sắp theo mã (`BTreeMap`) nên không phụ thuộc thứ tự tuỳ chọn.
pub(crate) fn key(choice: &Choice) -> String {
    choice.iter().map(|(code, value)| format!("{code}={value}")).collect::<Vec<_>>().join("|")
}

/// Lựa chọn của một biến thể có sẵn khi sản phẩm đổi sang tuỳ chọn `options`: tuỳ chọn mới nhận giá trị đầu, tuỳ chọn bỏ thì
/// bỏ. `None`: giá trị biến thể đang chọn không còn.
pub(crate) fn remap(options: &[ProductOption], choice: &Choice) -> Option<Choice> {
    let pick = |option: &ProductOption| {
        let value = match choice.get(&option.code) {
            Some(value) => option.values.iter().find(|known| known.code == *value)?,
            None => option.values.first()?,
        };
        Some((option.code.clone(), value.code.clone()))
    };
    options.iter().map(pick).collect()
}

/// Vị trí của lựa chọn theo thứ tự tuỳ chọn và giá trị đã khai: để sắp biến thể S, M, L chứ không theo bảng chữ cái.
pub(crate) fn rank(options: &[ProductOption], choice: &Choice) -> Vec<usize> {
    let position = |option: &ProductOption| {
        let chosen = choice.get(&option.code);
        option.values.iter().position(|value| Some(&value.code) == chosen).unwrap_or(usize::MAX)
    };
    options.iter().map(position).collect()
}

/// Tên ở ngôn ngữ `locale`, không có thì ngôn ngữ mặc định, rồi tên đầu tiên.
pub(crate) fn name_in<'a>(names: &'a Names, locale: &str, default: &str) -> &'a str {
    let found = names.get(locale).or_else(|| names.get(default)).or_else(|| names.values().next());
    found.map(String::as_str).unwrap_or_default()
}

pub(crate) fn to_json<T: Serialize>(value: &T) -> Result<String, Error> {
    serde_json::to_string(value).map_err(Error::internal)
}

pub(crate) fn from_json<T: for<'a> Deserialize<'a>>(json: &str) -> Result<T, Error> {
    serde_json::from_str(json).map_err(Error::internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(vi: &str) -> Names {
        Names::from([("vi".to_owned(), vi.to_owned())])
    }

    fn option(name: &str, values: &[&str]) -> OptionInput {
        let values = values.iter().map(|value| (None, names(value))).collect();
        OptionInput { code: None, names: names(name), values }
    }

    fn checked(inputs: Vec<OptionInput>) -> Result<Vec<ProductOption>, Vec<String>> {
        let mut problems = Vec::new();
        let options = check(inputs, &mut problems);
        let codes =
            problems.into_iter().map(|problem| format!("{}:{}", problem.field, problem.code));
        let codes: Vec<String> = codes.collect();
        if codes.is_empty() { Ok(options) } else { Err(codes) }
    }

    fn choice(pairs: &[(&str, &str)]) -> Choice {
        pairs.iter().map(|(code, value)| ((*code).to_owned(), (*value).to_owned())).collect()
    }

    #[test]
    fn ma_lam_tu_ten_va_khong_trung() {
        let options = checked(vec![option("Màu", &["Đỏ", "Xanh lá"])]).unwrap();
        assert_eq!(options[0].code, "mau");
        assert_eq!(options[0].values[1].code, "xanh-la");
        assert_eq!(
            checked(vec![option("Màu", &["Đỏ", "đo"])]),
            Err(vec!["options.values.code:duplicate".to_owned()])
        );
        assert_eq!(
            checked(vec![option("A", &["1"]), option("a", &["1"])]),
            Err(vec!["options.code:duplicate".to_owned()])
        );
        assert_eq!(checked(vec![option("A", &[])]), Err(vec!["options.values:length".to_owned()]));
        assert!(checked((0..4).map(|n| option(&format!("O{n}"), &["1"])).collect()).is_err());
    }

    #[test]
    fn lua_chon_theo_tuy_chon_moi() {
        let options =
            checked(vec![option("Cỡ", &["S", "M"]), option("Màu", &["Đỏ", "Xanh"])]).unwrap();
        // Thêm tuỳ chọn: nhận giá trị đầu; bỏ tuỳ chọn: bỏ; giá trị không còn: không đổi được.
        assert_eq!(
            remap(&options, &choice(&[("co", "m")])),
            Some(choice(&[("co", "m"), ("mau", "do")]))
        );
        assert_eq!(
            remap(&options[..1], &choice(&[("co", "s"), ("mau", "do")])),
            Some(choice(&[("co", "s")]))
        );
        assert_eq!(remap(&options, &choice(&[("co", "xl")])), None);
        assert_eq!(rank(&options, &choice(&[("co", "m"), ("mau", "do")])), [1, 0]);
        assert_eq!(key(&choice(&[("mau", "do"), ("co", "m")])), "co=m|mau=do");
        let mut problems = Vec::new();
        check_choice(&options, &choice(&[("co", "s"), ("mau", "do")]), &mut problems);
        assert!(problems.is_empty());
        for bad in
            [&[("co", "s")][..], &[("co", "s"), ("mau", "tim")], &[("co", "s"), ("size", "do")]]
        {
            let mut problems = Vec::new();
            check_choice(&options, &choice(bad), &mut problems);
            assert_eq!(problems.len(), 1, "{bad:?}");
        }
    }
}
