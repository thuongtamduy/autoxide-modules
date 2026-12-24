//! Luật kiểm dữ liệu vào và các lỗi của module, tách khỏi `service.rs`. Mọi hàm kiểm gom lỗi vào `problems` để báo
//! tất cả một lần.

use autoxide_kernel::db::is_unique_violation;
use autoxide_kernel::error::{Error, FieldError};
use catalog::api::PageRef;
use modules_common::languages::is_locale;
use uuid::Uuid;

use crate::catalog_pages::{self, CatalogTargetBody};
use crate::link;
use crate::service::Menu;
use crate::tree::{LayoutProblem, MAX_DEPTH, MAX_ITEMS, Refusal};

pub(crate) const NAME_MAX_LENGTH: usize = 200;
pub(crate) const LABEL_MAX_LENGTH: usize = 200;
pub(crate) const LOCATION_MAX_LENGTH: usize = 64;

/// Số chuyên mục con tối đa một mục tự liệt kê.
pub(crate) const AUTO_CHILDREN_MAX: u32 = 50;

/// Đích của một mục đã kiểm: đúng một trong bốn (hay không có gì: mục nhóm).
#[derive(Debug, Clone, Default)]
pub(crate) struct Target {
    pub url: Option<String>,
    pub entry_id: Option<Uuid>,
    pub term_id: Option<Uuid>,
    pub catalog: Option<PageRef>,
}

impl Target {
    /// Trỏ tới một thứ có tên: nhãn được để trống.
    pub(crate) fn is_object(&self) -> bool {
        self.entry_id.is_some() || self.term_id.is_some() || self.catalog.is_some()
    }
}

/// Đích như người gọi gửi, chưa kiểm.
#[derive(Debug, Clone, Default)]
pub(crate) struct Given<'a> {
    pub url: Option<&'a str>,
    pub entry_id: Option<Uuid>,
    pub term_id: Option<Uuid>,
    pub catalog: Option<&'a CatalogTargetBody>,
}

impl Given<'_> {
    pub(crate) fn is_object(&self) -> bool {
        self.entry_id.is_some() || self.term_id.is_some() || self.catalog.is_some()
    }
}

// ---- kiểm dữ liệu vào: báo mọi lỗi một lần ----

pub(crate) fn check_name(name: &str, problems: &mut Vec<FieldError>) -> String {
    let name = name.trim();
    if !(1..=NAME_MAX_LENGTH).contains(&name.chars().count()) || name.chars().any(char::is_control)
    {
        problems.push(
            FieldError::new(
                "name",
                "length",
                "must be 1 to {name_max_length} characters, not only spaces",
            )
            .with_param("name_max_length", NAME_MAX_LENGTH),
        );
    }
    name.to_owned()
}

/// Ký tự không được có trong chữ hiển thị (nhãn, badge, ô nổi bật): ký tự điều khiển và ký tự định dạng / vô hình
/// của Unicode. Chúng đổi chiều chữ (`U+202A–202E`, `U+2066–2069`: nhãn "gpj.elbat" trông như "table.jpg"), hay làm
/// chữ trông giống nhau mà khác nhau (`U+200B–200F`, `U+2060–2064`, `U+FEFF`, `U+00AD`…), nên người đọc bị đánh lừa.
/// MỘT hàm chung cho mọi chữ hiển thị; kiểm cả lúc ghi lẫn lúc đọc ra endpoint công khai.
pub(crate) fn is_forbidden_text_char(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}'            // dấu gạch nối mềm
            | '\u{034F}'          // combining grapheme joiner
            | '\u{061C}'          // Arabic letter mark (đổi chiều chữ)
            | '\u{115F}'..='\u{1160}' // Hangul filler
            | '\u{17B4}'..='\u{17B5}' // Khmer vowel vô hình
            | '\u{180B}'..='\u{180E}' // Mongolian selector / separator
            | '\u{200B}'..='\u{200F}' // rộng bằng 0, ZWNJ, ZWJ, LRM, RLM
            | '\u{2028}'..='\u{202E}' // ngắt dòng / đoạn, LRE RLE PDF LRO RLO
            | '\u{2060}'..='\u{206F}' // word joiner, ký tự vô hình, đóng / mở cô lập chiều, ký tự định dạng cũ
            | '\u{2800}'          // Braille trống
            | '\u{3164}'          // Hangul filler
            | '\u{FE00}'..='\u{FE0E}' // variation selector (trừ FE0F của emoji)
            | '\u{FEFF}'          // BOM / zero width no-break space
            | '\u{FFA0}'          // Halfwidth Hangul filler
            | '\u{FFF9}'..='\u{FFFC}' // interlinear annotation, ký tự thay thế đối tượng
            | '\u{E0000}'..='\u{E007F}' // ký tự thẻ
            | '\u{E0100}'..='\u{E01EF}' // variation selector bổ sung
        )
}

/// Chữ hiển thị đã cắt khoảng trắng hai đầu, `Some` khi độ dài trong `1..=max` ký tự và không có ký tự bị cấm.
pub(crate) fn clean_text(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    ((1..=max).contains(&text.chars().count()) && !text.chars().any(is_forbidden_text_char))
        .then(|| text.to_owned())
}

/// Nhãn là văn bản thường (không HTML): giao diện in ra phải escape. Ký tự điều khiển và ký tự định dạng / vô hình
/// ([`is_forbidden_text_char`]) bị chặn.
pub(crate) fn check_label(label: &str, problems: &mut Vec<FieldError>) -> String {
    let label = label.trim();
    if clean_text(label, LABEL_MAX_LENGTH).is_none() {
        problems.push(
            FieldError::new(
                "label",
                "length",
                "must be 1 to {label_max_length} characters without control or invisible characters, not only spaces",
            )
            .with_param("label_max_length", LABEL_MAX_LENGTH),
        );
    }
    label.to_owned()
}

/// Nhãn của mục trỏ tới bài viết / chuyên mục / thẻ được phép rỗng (công khai lấy tiêu đề bài hay tên term); mục
/// khác thì nhãn bắt buộc như [`check_label`]. `points_to_object` là đích sau khi lưu.
pub(crate) fn check_item_label(
    label: &str,
    points_to_object: bool,
    problems: &mut Vec<FieldError>,
) -> String {
    if points_to_object && label.trim().is_empty() {
        return String::new();
    }
    check_label(label, problems)
}

/// `header`, `footer`, `footer-links`, `side_menu`: chữ thường, số, nối bằng một `-` hay `_`.
pub(crate) fn check_location(location: &str, problems: &mut Vec<FieldError>) -> String {
    let location = location.trim();
    let mut previous_separator = true;
    let valid = (1..=LOCATION_MAX_LENGTH).contains(&location.len())
        && location.bytes().all(|byte| {
            let separator = matches!(byte, b'-' | b'_');
            let ok = (byte.is_ascii_lowercase() || byte.is_ascii_digit())
                || (separator && !previous_separator);
            previous_separator = separator;
            ok
        })
        && !previous_separator;
    if !valid {
        problems.push(
            FieldError::new(
                "location",
                "format",
                "must be lower-case letters a-z and digits joined by single `-` or `_`, at most {location_max_length} characters",
            )
            .with_param("location_max_length", LOCATION_MAX_LENGTH),
        );
    }
    location.to_owned()
}

pub(crate) fn check_locale(locale: &str, problems: &mut Vec<FieldError>) -> String {
    let locale = locale.trim();
    if !is_locale(locale) {
        problems.push(FieldError::new(
            "locale",
            "format",
            "must be a language code such as `vi` or `en-US`",
        ));
    }
    locale.to_owned()
}

/// Đích của mục: tối đa một trong `url`, `entry_id`, `term_id`, `catalog`; không có gì là mục nhóm (tiêu đề). Lúc sửa, không gửi
/// gì là giữ đích; `heading = true` là đổi thành mục nhóm (bỏ đích cũ), không đi cùng đích nào.
pub(crate) fn check_target(
    asked: Given<'_>,
    heading: bool,
    problems: &mut Vec<FieldError>,
) -> Option<Target> {
    let Given { url, entry_id, term_id, catalog } = asked;
    let given = usize::from(url.is_some())
        + usize::from(entry_id.is_some())
        + usize::from(term_id.is_some())
        + usize::from(catalog.is_some());
    if given > 1 {
        problems.push(if catalog.is_some() {
            FieldError::new(
                "catalog",
                "exclusive",
                "cannot be given together with `url`, `entry_id` or `term_id`: an item points to one thing",
            )
        } else if term_id.is_some() {
            FieldError::new(
                "term_id",
                "exclusive",
                "cannot be given together with `url` or `entry_id`: an item points to one thing",
            )
        } else {
            FieldError::new(
                "url",
                "exclusive",
                "cannot be given together with `entry_id`: an item points to one thing",
            )
        });
        return None;
    }
    if given == 0 {
        return heading.then(Target::default);
    }
    if heading {
        problems.push(FieldError::new(
            "heading",
            "exclusive",
            "cannot be given together with `url`, `entry_id`, `term_id` or `catalog`: a heading points to nothing",
        ));
        return None;
    }
    if let Some(url) = url {
        return match link::check(url) {
            Ok(url) => Some(Target { url: Some(url), ..Target::default() }),
            Err(reason) => {
                problems.push(link_problem(reason));
                None
            }
        };
    }
    if catalog.is_some() {
        let catalog = Some(catalog_pages::check(catalog, problems)?);
        return Some(Target { catalog, ..Target::default() });
    }
    Some(Target { entry_id, term_id, ..Target::default() })
}

/// `auto_children` đã kiểm: `Some(n)` với `n` trong 1..=50; `None` là tắt (0 hay không gửi). Quá 50: lỗi.
pub(crate) fn check_auto_children(
    value: Option<u32>,
    problems: &mut Vec<FieldError>,
) -> Option<i32> {
    match value {
        None | Some(0) => None,
        Some(n) if n <= AUTO_CHILDREN_MAX => i32::try_from(n).ok(),
        Some(_) => {
            problems.push(
                FieldError::new(
                    "auto_children",
                    "range",
                    "must be 1 to {auto_children_max} (0 turns it off)",
                )
                .with_param("auto_children_max", AUTO_CHILDREN_MAX),
            );
            None
        }
    }
}

/// `auto_children` đòi mục trỏ tới một chuyên mục (thẻ, bài, link và mục nhóm không có mục con).
pub(crate) fn children_unsupported() -> Error {
    Error::validation(vec![FieldError::new(
        "auto_children",
        "unsupported",
        "only an item that points to a category can list its sub-categories",
    )])
}

/// Mục trỏ tới term thì term phải có (và có tên ở ngôn ngữ của menu: công khai chỉ hiện term như vậy).
pub(crate) fn term_missing(id: Uuid) -> Error {
    Error::validation(vec![
        FieldError::new(
            "term_id",
            "not_found",
            "must be an existing category or tag with a name in the language of the menu",
        )
        .with_param("id", id),
    ])
}

fn link_problem(reason: &str) -> FieldError {
    if reason == "length" {
        FieldError::new("url", "length", "must be 1 to {url_max_length} characters")
            .with_param("url_max_length", link::URL_MAX_LENGTH)
    } else {
        FieldError::new(
            "url",
            "link",
            "must be an `http://`, `https://`, `mailto:` or `tel:` address, or a path on the site starting with a single `/`",
        )
    }
}

// ---- lỗi ----

pub(crate) fn menu_exists(error: Error, menu: &Menu) -> Error {
    if is_unique_violation(&error) {
        Error::conflict(
            "menus.menu_exists",
            "This website already has a menu for location `{location}` in language `{locale}`.",
        )
        .with_param("location", &menu.location)
        .with_param("locale", &menu.locale)
    } else {
        error
    }
}

// `code` là hợp đồng với client và là i18n key: câu tiếng Anh ở đây là mặc định, bản tiếng Việt ở `locales/vi.json`.
pub(crate) fn menu_not_found(id: Uuid) -> Error {
    Error::not_found("menus.menu_not_found", "There is no menu `{id}`.").with_param("id", id)
}

pub(crate) fn item_not_found(id: Uuid) -> Error {
    Error::not_found("menus.item_not_found", "There is no item `{id}` in this menu.")
        .with_param("id", id)
}

/// `site` không đúng dạng khoá website (kể cả rỗng): 400, không phản chiếu giá trị.
pub(crate) fn site_invalid() -> Error {
    Error::bad_request(
        "menus.site_invalid",
        "`site` must be a website key: lower-case letters a-z, digits and `-`, at most 40 characters.",
    )
}

/// Website `site` không có (cài đặt `content.sites` không khai, hay nút của nó không còn).
pub(crate) fn site_not_found(key: &str) -> Error {
    Error::not_found(
        "menus.site_not_found",
        "There is no website `{site}`: the tenant setting `content.sites` does not name it, or its unit no longer \
         exists.",
    )
    .with_param("site", key)
}

pub(crate) fn public_not_found(location: &str, locale: &str) -> Error {
    Error::not_found(
        "menus.public_menu_not_found",
        "There is no menu for location `{location}` in language `{locale}`.",
    )
    .with_param("location", location)
    .with_param("locale", locale)
}

/// Cây từ chối một thay đổi: báo ở trường `parent_id` (hay `items` khi quá số mục).
pub(crate) fn refusal(refusal: Refusal) -> Error {
    let problem = match refusal {
        Refusal::ParentMissing => {
            FieldError::new("parent_id", "not_found", "must be an item of this menu")
        }
        Refusal::Cycle => FieldError::new(
            "parent_id",
            "cycle",
            "cannot be the item itself or one of its sub-items",
        ),
        Refusal::TooDeep => FieldError::new(
            "parent_id",
            "depth",
            "would make the menu deeper than {max_depth} levels",
        )
        .with_param("max_depth", MAX_DEPTH),
        Refusal::TooMany => {
            FieldError::new("items", "limit", "a menu holds at most {max_items} items")
                .with_param("max_items", MAX_ITEMS)
        }
    };
    Error::validation(vec![problem])
}

pub(crate) fn layout_problem(problem: LayoutProblem) -> Error {
    let field = match problem {
        LayoutProblem::Duplicate(id) => {
            FieldError::new("items", "duplicate", "lists the item `{id}` more than once")
                .with_param("id", id)
        }
        LayoutProblem::Unknown(id) => {
            FieldError::new("items", "unknown", "lists the item `{id}`, which is not in this menu")
                .with_param("id", id)
        }
        LayoutProblem::Missing(id) => FieldError::new(
            "items",
            "missing",
            "must list every item of the menu; `{id}` is missing",
        )
        .with_param("id", id),
        LayoutProblem::TooDeep => {
            FieldError::new("items", "depth", "is deeper than {max_depth} levels")
                .with_param("max_depth", MAX_DEPTH)
        }
    };
    Error::validation(vec![field])
}
