//! Kiểm thứ người ta gõ vào: tên, email, số điện thoại, ngày sinh, giới tính, ngôn ngữ, ghi chú; và khoá tìm của một khách.

use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::i18n::canonical_locale;
use autoxide_kernel::search::word_key;
use autoxide_kernel::time::{Date, Timestamp};
use modules_common::contact;

use crate::entity::Customer;
use crate::law;
use crate::settings::Optional;

pub(crate) const NAME_MAX: usize = 200;
const LOCALE_MAX: usize = 35;
const GENDERS: [&str; 3] = ["female", "male", "other"];

/// `Debug` chỉ in các trường nêu tên: dữ liệu của một người không lọt vào log qua `{:?}`.
macro_rules! hides_personal_data {
    ($type:ident $(, $field:ident)*) => {
        impl std::fmt::Debug for $type {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct(stringify!($type))$(.field(stringify!($field), &self.$field))*.finish_non_exhaustive()
            }
        }
    };
}
pub(crate) use hides_personal_data;

/// Ký tự không nhìn thấy hay đảo chiều chữ: dùng để giả tên, giấu chữ.
fn is_hidden(character: char) -> bool {
    character.is_control()
        || matches!(character, '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
            | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

fn hidden(field: String) -> FieldError {
    FieldError::new(field, "characters", "must not contain control or invisible characters")
}

/// Lỗi 422 khi có gì sai.
pub(crate) fn finish(problems: Vec<FieldError>) -> Result<(), Error> {
    if problems.is_empty() { Ok(()) } else { Err(Error::validation(problems)) }
}

/// Một dòng chữ: bỏ khoảng trắng hai đầu, `min`–`max` ký tự, không ký tự ẩn.
pub(crate) fn line(
    field: &str,
    text: &str,
    min: usize,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = text.trim();
    let length = text.chars().count();
    if length < min || length > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters, not only spaces")
                .with_param("min", min)
                .with_param("max", max),
        );
    } else if text.chars().any(is_hidden) {
        problems.push(hidden(field.to_owned()));
    }
    text.to_owned()
}

/// Chữ nhiều dòng: như [`line`], cho phép xuống dòng và tab.
pub(crate) fn paragraphs(
    field: &str,
    text: &str,
    min: usize,
    max: usize,
    problems: &mut Vec<FieldError>,
) -> String {
    let text = text.trim().replace("\r\n", "\n");
    let length = text.chars().count();
    if length < min || length > max {
        problems.push(
            FieldError::new(field, "length", "must be {min} to {max} characters, not only spaces")
                .with_param("min", min)
                .with_param("max", max),
        );
    } else if text.chars().any(|one| !matches!(one, '\n' | '\t') && is_hidden(one)) {
        problems.push(hidden(field.to_owned()));
    }
    text
}

/// Số điện thoại dạng quốc tế; chữ trống là không có.
pub(crate) fn phone(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    if raw.trim().is_empty() {
        return None;
    }
    let phone = contact::normalized_phone(raw);
    if phone.is_none() {
        problems.push(FieldError::new(
            field,
            "phone",
            "must be a phone number, e.g. `0912 345 678` or `+84 912 345 678`",
        ));
    }
    phone
}

fn email(field: &str, raw: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    if raw.trim().is_empty() {
        return None;
    }
    let email = contact::normalized(raw);
    if email.is_none() {
        problems.push(FieldError::new(field, "email", "must be an email address"));
    }
    email
}

/// Thứ gửi lên về một khách. `None`: không đổi (hay không có, khi tạo). Chữ trống: bỏ giá trị đang có.
#[derive(Clone, Default)]
pub(crate) struct ProfileInput {
    pub name: Option<String>,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub birth_date: Option<String>,
    pub gender: Option<String>,
    pub locale: Option<String>,
}

/// Phần hồ sơ mà chính người mua cũng sửa được, đã kiểm.
#[derive(Clone, Default, PartialEq, Eq)]
pub(crate) struct Profile {
    pub name: String,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub birth_date: Option<Date>,
    pub gender: Option<String>,
    pub locale: Option<String>,
}

hides_personal_data!(ProfileInput);
hides_personal_data!(Profile);

impl Profile {
    pub(crate) fn of(customer: &Customer) -> Self {
        Profile {
            name: customer.name.clone(),
            email: customer.email.clone(),
            phone: customer.phone.clone(),
            birth_date: customer.birth_date,
            gender: customer.gender.clone(),
            locale: customer.locale.clone(),
        }
    }

    /// Hồ sơ sau khi áp `input` lên. `at` đặt trước tên trường trong lỗi (`lines.3.`). `allowed`: trường tuỳ chọn nào cửa hàng đang thu.
    pub(crate) fn changed(
        &self,
        input: &ProfileInput,
        allowed: Optional,
        at: &str,
        problems: &mut Vec<FieldError>,
    ) -> Profile {
        let field = |name: &str| format!("{at}{name}");
        let mut after = self.clone();
        // Tên bắt buộc khi tạo: hồ sơ chưa có tên mà không gửi thì báo thiếu.
        if input.name.is_some() || self.name.is_empty() {
            let name = input.name.as_deref().unwrap_or_default();
            after.name = line(&field("name"), name, 1, NAME_MAX, problems);
        }
        if let Some(raw) = &input.email {
            after.email = email(&field("email"), raw, problems);
        }
        if let Some(raw) = &input.phone {
            after.phone = phone(&field("phone"), raw, problems);
        }
        if let Some(raw) = &input.birth_date {
            after.birth_date = birth_date(field("birth_date"), raw, allowed.birth_date, problems);
        }
        if let Some(raw) = &input.gender {
            after.gender = gender(field("gender"), raw, allowed.gender, problems);
        }
        if let Some(raw) = &input.locale {
            after.locale = locale(field("locale"), raw, problems);
        }
        after
    }

    /// Tên các trường khác nhau giữa hai hồ sơ, cho event.
    pub(crate) fn differences(&self, other: &Profile) -> Vec<String> {
        [
            ("name", self.name != other.name),
            ("email", self.email != other.email),
            ("phone", self.phone != other.phone),
            ("birth_date", self.birth_date != other.birth_date),
            ("gender", self.gender != other.gender),
            ("locale", self.locale != other.locale),
        ]
        .into_iter()
        .filter(|(_, differs)| *differs)
        .map(|(name, _)| name.to_owned())
        .collect()
    }
}

fn not_collected(field: String) -> FieldError {
    FieldError::new(
        field,
        "not_collected",
        "is not collected by this shop: an administrator has to turn it on first",
    )
}

fn birth_date(
    field: String,
    raw: &str,
    allowed: bool,
    problems: &mut Vec<FieldError>,
) -> Option<Date> {
    let raw = raw.trim();
    // Bỏ giá trị cũ thì luôn được, kể cả khi cửa hàng đã thôi thu.
    if raw.is_empty() {
        return None;
    }
    if !allowed {
        problems.push(not_collected(field));
        return None;
    }
    let today = law::today();
    // Đúng dạng `YYYY-MM-DD`: `%Y` đọc cả năm ngắn hơn.
    let date = Date::parse_from_str(raw, "%Y-%m-%d").ok().filter(|_| raw.len() == 10);
    let Some(date) = date.filter(|date| *date <= today && date.year() >= 1900) else {
        problems.push(FieldError::new(field, "date", "must be a past date written `YYYY-MM-DD`"));
        return None;
    };
    if law::is_child(date, today) {
        problems.push(
            FieldError::new(
                field,
                "child",
                "is that of a person under {age}: keeping a child's data needs the consent of a parent or guardian, which \
                 this shop does not collect here",
            )
            .with_param("age", law::CHILD_UNDER),
        );
        return None;
    }
    Some(date)
}

fn gender(
    field: String,
    raw: &str,
    allowed: bool,
    problems: &mut Vec<FieldError>,
) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if !allowed {
        problems.push(not_collected(field));
        return None;
    }
    if !GENDERS.contains(&raw) {
        problems.push(FieldError::new(field, "choice", "must be `female`, `male` or `other`"));
        return None;
    }
    Some(raw.to_owned())
}

fn locale(field: String, raw: &str, problems: &mut Vec<FieldError>) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let locale = canonical_locale(raw).filter(|locale| locale.len() <= LOCALE_MAX);
    if locale.is_none() {
        problems.push(FieldError::new(field, "locale", "must be a language code such as `vi`"));
    }
    locale
}

/// Khoá tìm của một khách: tên, email, và số điện thoại ở các dạng người ta hay gõ (`+84912…`, `0912…`, `912…`).
pub(crate) fn search_text(profile: &Profile) -> String {
    let phone = profile.phone.as_deref().unwrap_or_default();
    let local = phone.strip_prefix("+84").map(|rest| format!("0{rest} {rest}")).unwrap_or_default();
    let email = profile.email.as_deref().unwrap_or_default();
    word_key(&format!("{} {email} {phone} {local}", profile.name))
}

/// Thứ gõ vào ô tìm là một email hay một số điện thoại TRỌN VẸN, đã về dạng chuẩn.
pub(crate) enum Exact {
    Email(String),
    Phone(String),
}

pub(crate) fn exact(typed: &str) -> Option<Exact> {
    if typed.contains('@') {
        return contact::normalized(typed).map(Exact::Email);
    }
    contact::normalized_phone(typed).map(Exact::Phone)
}

/// Phiên bản kế tiếp của một dòng (`updated_at`): luôn lớn hơn phiên bản trước, kể cả khi hai lần sửa rơi vào cùng một micro giây hay đồng
/// hồ máy chủ lùi — không thì `If-Match` cũ vẫn khớp.
pub(crate) fn next_version(previous: Timestamp) -> Timestamp {
    let after = previous.checked_add(autoxide_kernel::time::Duration::from_micros(1));
    Timestamp::now().max(after.unwrap_or(previous))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Optional = Optional { birth_date: true, gender: true };

    fn input(field: &str, value: &str) -> ProfileInput {
        let value = Some(value.to_owned());
        let mut input = ProfileInput { name: Some("Ada".to_owned()), ..ProfileInput::default() };
        match field {
            "name" => input.name = value,
            "email" => input.email = value,
            "phone" => input.phone = value,
            "birth_date" => input.birth_date = value,
            "gender" => input.gender = value,
            _ => input.locale = value,
        }
        input
    }

    fn codes(field: &str, value: &str, allowed: Optional) -> Vec<String> {
        let mut problems = Vec::new();
        Profile::default().changed(&input(field, value), allowed, "", &mut problems);
        problems.iter().map(|problem| problem.code.to_string()).collect()
    }

    #[test]
    fn tung_truong_bao_dung_loi() {
        for (field, value, code) in [
            ("name", "  ", "length"),
            ("name", "A\u{202e}b", "characters"),
            ("email", "a@b", "email"),
            ("phone", "123", "phone"),
            ("birth_date", "31/12/1990", "date"),
            ("birth_date", "2999-01-01", "date"),
            ("gender", "nam", "choice"),
            ("locale", "tiếng Việt", "locale"),
        ] {
            assert_eq!(codes(field, value, ALL), [code], "{field}={value}");
        }
        for (field, value) in [
            ("email", " Ada@Example.com "),
            ("phone", "0912 345 678"),
            ("birth_date", "1990-12-31"),
            ("gender", "other"),
            ("locale", "vi"),
            ("birth_date", ""),
        ] {
            assert_eq!(codes(field, value, ALL), [""; 0], "{field}={value}");
        }
        // Cửa hàng không thu thì từ chối, nhưng vẫn bỏ được giá trị cũ.
        let none = Optional::default();
        assert_eq!(codes("birth_date", "1990-12-31", none), ["not_collected"]);
        assert_eq!(codes("gender", "male", none), ["not_collected"]);
        assert_eq!(codes("gender", "", none), [""; 0]);
    }

    #[test]
    fn khoa_tim_co_moi_dang_cua_so() {
        let profile = Profile {
            name: "Trần Ánh".to_owned(),
            email: Some("anh.tran@example.com".to_owned()),
            phone: Some("+84912345678".to_owned()),
            ..Profile::default()
        };
        let key = search_text(&profile);
        for word in [" tran ", " anh ", " example ", " 84912345678 ", " 0912345678 ", " 912345678 "]
        {
            assert!(key.contains(word), "{word}: {key}");
        }
    }
}
