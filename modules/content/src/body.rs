//! Thân bài: JSON theo cấu trúc ProseMirror / Tiptap (`type`, `attrs`, `content`, `marks`, `text`).
//!
//! Máy chủ TỪ CHỐI MẶC ĐỊNH: chỉ nhận node, mark, thuộc tính có trong danh sách dưới đây. Link chỉ là đường dẫn trong
//! site (`/…`, không `//`), neo (`#…`) hay địa chỉ có scheme trong [`LINK_SCHEMES`]; ảnh chỉ giữ id file của core
//! (không `src`); `embed` chỉ ở dạng nhúng được trong [`EMBEDS`] (`https://`). Mọi lỗi báo một lần, mỗi lỗi kèm vị trí
//! trong JSON (`body.content[2].attrs.href`). Không bao giờ lưu HTML: website tự dựng từ JSON và PHẢI coi mọi chuỗi
//! (chữ, `alt`, chú thích) là chữ thường, không phải HTML.
//!
//! Kiểm xong thì đếm luôn số chữ và thời gian đọc.

use autoxide_kernel::error::FieldError;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::redirects_check::is_invisible;

/// Kích thước tối đa của thân bài (byte JSON gọn). Request HTTP của core tối đa 1 MiB, nên còn chỗ cho các trường khác.
pub(crate) const MAX_BYTES: usize = 512 * 1024;
/// Độ sâu lồng tối đa của cây node (`doc` không tính). Cũng giữ đệ quy của bộ kiểm trong giới hạn.
pub(crate) const MAX_DEPTH: usize = 32;
/// Số node tối đa.
pub(crate) const MAX_NODES: usize = 20_000;
/// Báo tối đa chừng này lỗi rồi thêm một dòng "còn nữa": đủ để sửa, tránh response khổng lồ cho JSON hỏng hàng loạt.
const MAX_ERRORS: usize = 100;
/// Tốc độ đọc dùng để tính `reading_time_minutes` (chữ mỗi phút).
pub(crate) const WORDS_PER_MINUTE: i32 = 238;
/// Độ dài tối đa của một địa chỉ (link, embed).
const MAX_URL_LENGTH: usize = 2048;

/// Scheme link được nhận. Mọi scheme khác (`javascript:`, `data:`, `vbscript:`, `file:`…) bị từ chối.
pub(crate) const LINK_SCHEMES: &[&str] = &["http", "https", "mailto", "tel"];
/// Địa chỉ nhúng được nhận: (host đúng nguyên văn, đầu đường dẫn), theo sau là id video. Chỉ dạng trang cho phép đặt
/// trong iframe (`/watch?v=…` của YouTube cấm điều đó), và không trang nào khác của các host này (`/redirect?q=…`).
pub(crate) const EMBEDS: &[(&str, &str)] = &[
    ("www.youtube.com", "/embed/"),
    ("youtube.com", "/embed/"),
    ("www.youtube-nocookie.com", "/embed/"),
    ("youtube-nocookie.com", "/embed/"),
    ("player.vimeo.com", "/video/"),
];
/// Độ dài tối đa của tên khoá / loại node do client gửi khi chép lại vào lỗi: response lỗi không phình theo input.
const MAX_ECHO_CHARS: usize = 64;
/// Giá trị `rel` của link được nhận (Tiptap mặc định gửi `noopener noreferrer nofollow`).
const LINK_RELS: &[&str] = &["noopener", "noreferrer", "nofollow", "ugc", "sponsored"];

/// Thân bài trống.
pub(crate) fn empty() -> Value {
    serde_json::json!({"type": "doc", "content": []})
}

/// Thân bài đã kiểm, sẵn để lưu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedBody {
    /// JSON gọn để lưu (cột `body`).
    pub json: String,
    pub word_count: i32,
    pub reading_time_minutes: i32,
}

impl CheckedBody {
    pub(crate) fn empty() -> Self {
        CheckedBody { json: empty().to_string(), word_count: 0, reading_time_minutes: 0 }
    }
}

/// Kiểm `body`; lỗi (trường tên `body…`) thêm vào `problems` để báo cùng lỗi của các trường khác.
pub(crate) fn check(body: &Value, problems: &mut Vec<FieldError>) -> Option<CheckedBody> {
    let json = body.to_string();
    if json.len() > MAX_BYTES {
        problems.push(
            FieldError::new(
                "body",
                "too_large",
                "is {size} bytes of JSON; at most {max_bytes} are accepted",
            )
            .with_param("size", json.len())
            .with_param("max_bytes", MAX_BYTES),
        );
        return None;
    }
    let mut checker = Checker::default();
    match body.as_object() {
        Some(doc) if doc.get("type").and_then(Value::as_str) == Some("doc") => {
            checker.keys(doc, "body", &["type", "content"]);
            checker.children(doc, "body", Place::Block, 1);
        }
        _ => checker.error(FieldError::new(
            "body",
            "invalid",
            "must be a document: an object whose `type` is `doc`",
        )),
    }
    // Cắt ở trần TRƯỚC khi thêm hai lỗi tổng: hai lỗi này luôn được báo.
    let mut errors = checker.errors;
    let more = errors.len() > MAX_ERRORS;
    errors.truncate(MAX_ERRORS);
    if checker.nodes > MAX_NODES {
        errors.push(
            FieldError::new("body", "too_many_nodes", "has {nodes} nodes; at most {max_nodes}")
                .with_param("nodes", checker.nodes)
                .with_param("max_nodes", MAX_NODES),
        );
    }
    if more {
        errors.push(
            FieldError::new(
                "body",
                "too_many_errors",
                "has more than {max_errors} problems; fix these and send it again",
            )
            .with_param("max_errors", MAX_ERRORS),
        );
    }
    if !errors.is_empty() {
        problems.append(&mut errors);
        return None;
    }
    let word_count = i32::try_from(count_words(&checker.text)).unwrap_or(i32::MAX);
    Some(CheckedBody { json, word_count, reading_time_minutes: reading_minutes(word_count) })
}

/// Số chữ: các cụm cách nhau bởi khoảng trắng có ít nhất một chữ cái hay chữ số (Unicode, nên `Đà Lạt` là 2 chữ, kể
/// cả khi dấu viết bằng ký tự tổ hợp). Dấu câu đứng riêng (`—`, `-`) không tính.
/// Dấu vân tay của thân bài đã lưu (FNV-1a 64 bit, hex): event ghi nó thay cho cả thân bài, để người nhận biết thân
/// bài có đổi không. Không dùng để bảo mật; ổn định giữa các bản build (khác `DefaultHasher` của Rust).
pub(crate) fn fingerprint(json: &str) -> String {
    let hash = json.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// ID file của mọi ảnh (node `image`) trong thân bài đã lưu, có thể lặp. Thân bài đã kiểm lúc lưu; chuỗi hỏng (không xảy
/// ra) coi như không có ảnh.
pub(crate) fn image_ids(json: &str) -> Vec<Uuid> {
    // Đa số bài không có ảnh trong thân: khỏi phân tích JSON tới 512 KiB.
    if !json.contains("\"fileId\"") {
        return Vec::new();
    }
    serde_json::from_str(json).map(|body| images_in(&body)).unwrap_or_default()
}

/// Như [`image_ids`], trên thân bài đã phân tích.
pub(crate) fn images_in(body: &Value) -> Vec<Uuid> {
    let mut found = Vec::new();
    // Ngăn xếp riêng thay cho đệ quy: không phụ thuộc độ sâu của cây.
    let mut waiting = vec![body];
    while let Some(node) = waiting.pop() {
        if node.get("type").and_then(Value::as_str) == Some("image") {
            let file = node.pointer("/attrs/fileId").and_then(Value::as_str);
            found.extend(file.and_then(|id| Uuid::parse_str(id).ok()));
        }
        waiting.extend(node.get("content").and_then(Value::as_array).into_iter().flatten());
    }
    found
}

/// `text` cắt còn [`MAX_ECHO_CHARS`] ký tự (thêm `…` khi cắt), để chép lại vào lỗi.
fn clip(text: &str) -> String {
    if text.chars().count() <= MAX_ECHO_CHARS {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(MAX_ECHO_CHARS).collect();
    clipped.push('…');
    clipped
}

pub(crate) fn count_words(text: &str) -> usize {
    text.split_whitespace().filter(|word| word.chars().any(char::is_alphanumeric)).count()
}

/// Thời gian đọc theo phút, làm tròn lên; 0 khi không có chữ.
pub(crate) fn reading_minutes(words: i32) -> i32 {
    if words <= 0 {
        return 0;
    }
    // Chia làm tròn lên; `div_ceil` của số có dấu chưa ổn định nên cộng tay (không tràn: `words` ≤ i32::MAX).
    words / WORDS_PER_MINUTE + i32::from(words % WORDS_PER_MINUTE != 0)
}

/// Nhóm node theo chỗ được đứng.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    /// Con của `doc`, `blockquote`, `listItem`, ô bảng.
    Block,
    /// Trong `paragraph`, `heading`.
    Inline,
    /// Trong `codeBlock`: chỉ chữ, không mark.
    PlainText,
    /// Trong danh sách: chỉ `listItem`.
    ListItem,
    /// Trong `table`: chỉ `tableRow`.
    TableRow,
    /// Trong `tableRow`: chỉ ô.
    TableCell,
}

#[derive(Default)]
struct Checker {
    errors: Vec<FieldError>,
    nodes: usize,
    /// Chữ thuần của thân bài, khối cách nhau bằng xuống dòng: để đếm chữ.
    text: String,
}

impl Checker {
    fn error(&mut self, error: FieldError) {
        // Giữ thêm một lỗi quá trần để biết còn nữa; `check` cắt và báo "còn nữa".
        if self.errors.len() <= MAX_ERRORS {
            self.errors.push(error);
        }
    }

    /// Báo khoá không nằm trong `allowed`.
    fn keys(&mut self, object: &Map<String, Value>, path: &str, allowed: &[&str]) {
        for key in object.keys() {
            if !allowed.contains(&key.as_str()) {
                let key = clip(key);
                self.error(
                    FieldError::new(
                        format!("{path}.{key}"),
                        "not_allowed",
                        "`{key}` is not allowed here",
                    )
                    .with_param("key", key),
                );
            }
        }
    }

    /// Kiểm mảng `content` của `node` (không có thì coi như rỗng).
    fn children(&mut self, node: &Map<String, Value>, path: &str, place: Place, depth: usize) {
        let Some(content) = node.get("content") else { return };
        let Some(items) = content.as_array() else {
            self.error(FieldError::new(format!("{path}.content"), "invalid", "must be an array"));
            return;
        };
        for (index, child) in items.iter().enumerate() {
            self.node(child, &format!("{path}.content[{index}]"), place, depth);
        }
    }

    fn node(&mut self, value: &Value, path: &str, place: Place, depth: usize) {
        self.nodes += 1;
        // Quá sâu: báo một lần ở node đầu tiên vượt rồi dừng, không đi tiếp xuống (đệ quy có giới hạn).
        if depth > MAX_DEPTH {
            self.error(
                FieldError::new(path, "too_deep", "nodes may nest at most {max_depth} levels")
                    .with_param("max_depth", MAX_DEPTH),
            );
            return;
        }
        let Some(node) = value.as_object() else {
            self.error(FieldError::new(path, "invalid", "must be an object"));
            return;
        };
        let Some(kind) = node.get("type").and_then(Value::as_str) else {
            self.error(FieldError::new(format!("{path}.type"), "required", "must be a node type"));
            return;
        };
        let fits = match kind {
            "text" => matches!(place, Place::Inline | Place::PlainText),
            "hardBreak" => place == Place::Inline,
            "listItem" => place == Place::ListItem,
            "tableRow" => place == Place::TableRow,
            "tableHeader" | "tableCell" => place == Place::TableCell,
            "paragraph" | "heading" | "bulletList" | "orderedList" | "blockquote" | "codeBlock"
            | "horizontalRule" | "image" | "table" | "embed" => place == Place::Block,
            _ => {
                self.error(
                    FieldError::new(
                        format!("{path}.type"),
                        "not_allowed",
                        "`{kind}` is not an allowed node type",
                    )
                    .with_param("kind", clip(kind)),
                );
                return;
            }
        };
        if !fits {
            self.error(
                FieldError::new(format!("{path}.type"), "misplaced", "`{kind}` cannot appear here")
                    .with_param("kind", clip(kind)),
            );
            return;
        }
        let depth = depth + 1;
        match kind {
            "text" => self.text(node, path, place),
            "hardBreak" => {
                self.keys(node, path, &["type"]);
                // Xuống dòng tách chữ: `a` + xuống dòng + `b` là hai chữ.
                self.text.push('\n');
            }
            "horizontalRule" => self.keys(node, path, &["type"]),
            "paragraph" => {
                self.keys(node, path, &["type", "content"]);
                self.children(node, path, Place::Inline, depth);
            }
            "heading" => {
                self.keys(node, path, &["type", "attrs", "content"]);
                let attrs = self.attrs(node, path, &["level"]);
                let level = attrs.and_then(|attrs| attrs.get("level")).and_then(Value::as_i64);
                // Cấp 1 dành cho tiêu đề bài.
                if !matches!(level, Some(2..=4)) {
                    self.error(FieldError::new(
                        format!("{path}.attrs.level"),
                        "range",
                        "must be 2, 3 or 4",
                    ));
                }
                self.children(node, path, Place::Inline, depth);
            }
            "bulletList" | "table" | "tableRow" => {
                self.keys(node, path, &["type", "content"]);
                let inner = match kind {
                    "bulletList" => Place::ListItem,
                    "table" => Place::TableRow,
                    _ => Place::TableCell,
                };
                self.children(node, path, inner, depth);
            }
            "orderedList" => {
                self.keys(node, path, &["type", "attrs", "content"]);
                self.ordered_list(node, path);
                self.children(node, path, Place::ListItem, depth);
            }
            "listItem" | "blockquote" => {
                self.keys(node, path, &["type", "content"]);
                self.children(node, path, Place::Block, depth);
            }
            "tableHeader" | "tableCell" => {
                self.keys(node, path, &["type", "attrs", "content"]);
                self.cell(node, path);
                self.children(node, path, Place::Block, depth);
            }
            "codeBlock" => {
                self.keys(node, path, &["type", "attrs", "content"]);
                self.code_block(node, path);
                self.children(node, path, Place::PlainText, depth);
            }
            "image" => self.image(node, path),
            "embed" => self.embed(node, path),
            _ => {}
        }
        // Hết một khối: xuống dòng để chữ của hai khối không dính nhau.
        if !matches!(kind, "text" | "hardBreak") {
            self.text.push('\n');
        }
    }

    /// `attrs` của node hay mark, chỉ với khoá trong `allowed`; không có (hay `null`) thì `None`.
    // Trả tham chiếu vào `node` (không sao chép): vòng đời `'a` nói kết quả sống bằng `node`, không bằng `self`.
    fn attrs<'a>(
        &mut self,
        node: &'a Map<String, Value>,
        path: &str,
        allowed: &[&str],
    ) -> Option<&'a Map<String, Value>> {
        match node.get("attrs") {
            None | Some(Value::Null) => None,
            Some(Value::Object(attrs)) => {
                self.keys(attrs, &format!("{path}.attrs"), allowed);
                Some(attrs)
            }
            Some(_) => {
                self.error(FieldError::new(
                    format!("{path}.attrs"),
                    "invalid",
                    "must be an object",
                ));
                None
            }
        }
    }

    fn ordered_list(&mut self, node: &Map<String, Value>, path: &str) {
        let Some(attrs) = self.attrs(node, path, &["start", "type"]) else { return };
        if let Some(start) = attrs.get("start")
            && !(start.is_null() || start.as_u64().is_some_and(|start| start >= 1))
        {
            self.error(FieldError::new(
                format!("{path}.attrs.start"),
                "range",
                "must be a whole number from 1",
            ));
        }
        if let Some(style) = attrs.get("type")
            && !(style.is_null()
                || style.as_str().is_some_and(|style| ["1", "a", "A", "i", "I"].contains(&style)))
        {
            self.error(FieldError::new(
                format!("{path}.attrs.type"),
                "invalid",
                "must be `1`, `a`, `A`, `i`, `I` or null",
            ));
        }
    }

    fn cell(&mut self, node: &Map<String, Value>, path: &str) {
        let Some(attrs) = self.attrs(node, path, &["colspan", "rowspan", "colwidth"]) else {
            return;
        };
        for span in ["colspan", "rowspan"] {
            if let Some(value) = attrs.get(span)
                && !value.as_u64().is_some_and(|n| (1..=100).contains(&n))
            {
                self.error(FieldError::new(
                    format!("{path}.attrs.{span}"),
                    "range",
                    "must be 1 to 100",
                ));
            }
        }
        if let Some(widths) = attrs.get("colwidth") {
            let valid = widths.is_null()
                || widths.as_array().is_some_and(|items| {
                    items.len() <= 100
                        && items.iter().all(|w| w.as_u64().is_some_and(|w| w <= 10_000))
                });
            if !valid {
                self.error(FieldError::new(
                    format!("{path}.attrs.colwidth"),
                    "invalid",
                    "must be a list of widths in pixels, or null",
                ));
            }
        }
    }

    fn code_block(&mut self, node: &Map<String, Value>, path: &str) {
        let Some(attrs) = self.attrs(node, path, &["language"]) else { return };
        if let Some(language) = attrs.get("language") {
            let valid = language.is_null()
                || language.as_str().is_some_and(|name| {
                    !name.is_empty()
                        && name.len() <= 32
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || "+#-_.".contains(c))
                });
            if !valid {
                self.error(FieldError::new(
                    format!("{path}.attrs.language"),
                    "invalid",
                    "must be a short language name like `rust`",
                ));
            }
        }
    }

    fn text(&mut self, node: &Map<String, Value>, path: &str, place: Place) {
        let allowed: &[&str] =
            if place == Place::PlainText { &["type", "text"] } else { &["type", "text", "marks"] };
        self.keys(node, path, allowed);
        match node.get("text").and_then(Value::as_str) {
            Some(text) if !text.is_empty() => self.text.push_str(text),
            _ => self.error(FieldError::new(
                format!("{path}.text"),
                "required",
                "must be a non-empty string",
            )),
        }
        if place == Place::PlainText {
            return;
        }
        let Some(marks) = node.get("marks") else { return };
        let Some(marks) = marks.as_array() else {
            self.error(FieldError::new(format!("{path}.marks"), "invalid", "must be an array"));
            return;
        };
        for (index, mark) in marks.iter().enumerate() {
            self.mark(mark, &format!("{path}.marks[{index}]"));
        }
    }

    fn mark(&mut self, value: &Value, path: &str) {
        let Some(mark) = value.as_object() else {
            self.error(FieldError::new(path, "invalid", "must be an object"));
            return;
        };
        match mark.get("type").and_then(Value::as_str) {
            Some("bold" | "italic" | "underline" | "strike" | "code") => {
                self.keys(mark, path, &["type"])
            }
            Some("link") => self.link(mark, path),
            Some(kind) => self.error(
                FieldError::new(
                    format!("{path}.type"),
                    "not_allowed",
                    "`{kind}` is not an allowed mark",
                )
                .with_param("kind", clip(kind)),
            ),
            None => self.error(FieldError::new(
                format!("{path}.type"),
                "required",
                "must be a mark type",
            )),
        }
    }

    /// Mark `link`. Nhận đúng các thuộc tính Tiptap gửi mặc định (`href`, `target`, `rel`, `class`) nhưng chỉ ở dạng vô
    /// hại; website tự quyết `rel` khi dựng.
    fn link(&mut self, mark: &Map<String, Value>, path: &str) {
        self.keys(mark, path, &["type", "attrs"]);
        let attrs = self.attrs(mark, path, &["href", "target", "rel", "class"]);
        let href = attrs.and_then(|attrs| attrs.get("href")).and_then(Value::as_str);
        if !href.is_some_and(safe_link) {
            self.error(
                FieldError::new(
                    format!("{path}.attrs.href"),
                    "unsafe_link",
                    "must be a path starting with `/`, a `#fragment`, or an address starting with one of: {schemes}",
                )
                .with_param("schemes", link_schemes()),
            );
        }
        let Some(attrs) = attrs else { return };
        if let Some(target) = attrs.get("target")
            && !(target.is_null() || target.as_str() == Some("_blank"))
        {
            self.error(FieldError::new(
                format!("{path}.attrs.target"),
                "invalid",
                "must be `_blank` or null",
            ));
        }
        if let Some(rel) = attrs.get("rel") {
            let valid = rel.is_null()
                || rel.as_str().is_some_and(|rel| {
                    rel.len() <= 100 && rel.split(' ').all(|word| LINK_RELS.contains(&word))
                });
            if !valid {
                self.error(
                    FieldError::new(
                        format!("{path}.attrs.rel"),
                        "invalid",
                        "must be null or words among: {words}",
                    )
                    .with_param("words", LINK_RELS.join(", ")),
                );
            }
        }
        if attrs.get("class").is_some_and(|class| !class.is_null()) {
            self.error(FieldError::new(format!("{path}.attrs.class"), "invalid", "must be null"));
        }
    }

    fn image(&mut self, node: &Map<String, Value>, path: &str) {
        self.keys(node, path, &["type", "attrs"]);
        let attrs = self.attrs(node, path, &["fileId", "alt", "caption"]);
        let file = attrs.and_then(|attrs| attrs.get("fileId")).and_then(Value::as_str);
        // Chỉ dạng chuẩn (chữ thường, có gạch nối), không `urn:uuid:…`, `{…}`, chữ hoa: website và kiểm file khi đăng
        // tìm theo đúng chuỗi đã lưu.
        let canonical =
            file.is_some_and(|id| Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id));
        if !canonical {
            self.error(FieldError::new(
                format!("{path}.attrs.fileId"),
                "required",
                "must be the id of a file",
            ));
        }
        let Some(attrs) = attrs else { return };
        for (key, max) in [("alt", 1000), ("caption", 2000)] {
            if let Some(value) = attrs.get(key)
                && !(value.is_null()
                    || value.as_str().is_some_and(|text| text.chars().count() <= max))
            {
                self.error(
                    FieldError::new(
                        format!("{path}.attrs.{key}"),
                        "invalid",
                        "must be text of at most {max} characters",
                    )
                    .with_param("max", max),
                );
            }
        }
        // Chú thích hiện trên trang nên tính vào số chữ; `alt` thì không (chỉ đọc khi ảnh không hiện).
        if let Some(caption) = attrs.get("caption").and_then(Value::as_str) {
            self.text.push('\n');
            self.text.push_str(caption);
        }
    }

    fn embed(&mut self, node: &Map<String, Value>, path: &str) {
        self.keys(node, path, &["type", "attrs"]);
        let attrs = self.attrs(node, path, &["url"]);
        let url = attrs.and_then(|attrs| attrs.get("url")).and_then(Value::as_str);
        if !url.is_some_and(embed_allowed) {
            self.error(
                FieldError::new(
                    format!("{path}.attrs.url"),
                    "host_not_allowed",
                    "must be an embed address: {forms}",
                )
                .with_param("forms", embed_forms()),
            );
        }
    }
}

fn embed_forms() -> String {
    EMBEDS
        .iter()
        .map(|(host, path)| format!("https://{host}{path}<id>"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn link_schemes() -> String {
    LINK_SCHEMES.iter().map(|scheme| format!("{scheme}:")).collect::<Vec<_>>().join(", ")
}

/// Ký tự không bao giờ có trong địa chỉ được nhận: khoảng trắng (mọi loại Unicode) và ký tự điều khiển (trình duyệt bỏ
/// tab / xuống dòng giữa chừng, nên `java\tscript:` thành `javascript:`), `\` (trình duyệt coi như `/`: `/\evil.com`
/// là `//evil.com`), và `<>"'` cùng dấu huyền (phòng khi website dựng HTML bằng nối chuỗi). Ký tự vô hình hay đảo chiều (U+202E) làm địa chỉ
/// người đọc thấy khác địa chỉ sẽ mở.
fn forbidden_in_url(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || is_invisible(c)
        || matches!(c, '\\' | '<' | '>' | '"' | '\'' | '`')
}

/// Link an toàn: đường dẫn trong site (`/…`, không `//`), neo (`#…`), hay địa chỉ có scheme trong [`LINK_SCHEMES`]
/// (`http` / `https` phải có host, không có `người dùng@` trước host: `https://bank.example@evil.example` mở `evil.example`). Đường dẫn tương đối không có `/` (`trang.html`, `evil.com`) bị từ chối: không biết
/// trình duyệt sẽ hiểu là gì.
pub(crate) fn safe_link(href: &str) -> bool {
    if href.is_empty() || href.len() > MAX_URL_LENGTH || href.chars().any(forbidden_in_url) {
        return false;
    }
    if let Some(rest) = href.strip_prefix('/') {
        return !rest.starts_with('/');
    }
    if href.starts_with('#') {
        return true;
    }
    // Scheme là phần trước dấu `:` đầu tiên, so đúng nguyên văn với danh sách (không phân biệt hoa thường): ký tự lạ
    // (`%6A`, ký tự vô hình) làm scheme không khớp nên bị từ chối.
    let Some((scheme, rest)) = href.split_once(':') else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    if !LINK_SCHEMES.contains(&scheme.as_str()) {
        return false;
    }
    match scheme.as_str() {
        "http" | "https" => rest
            .strip_prefix("//")
            .and_then(|after| after.split(['/', '?', '#']).next())
            .is_some_and(|authority| !authority.is_empty() && !authority.contains('@')),
        _ => !rest.is_empty(),
    }
}

/// `url` là địa chỉ nhúng theo một dạng của [`EMBEDS`]: `https://`, host đúng nguyên văn (không tên miền con khác,
/// không cổng, không `user@`), đường dẫn `<đầu>/<id>` với id chỉ gồm chữ, số, `-`, `_`; sau id chỉ có thể là `?…` /
/// `#…` (tham số của trình phát). Chỉ ký tự ASCII.
pub(crate) fn embed_allowed(url: &str) -> bool {
    if url.len() > MAX_URL_LENGTH || !url.is_ascii() || url.chars().any(forbidden_in_url) {
        return false;
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let Some(slash) = rest.find('/') else {
        return false;
    };
    let (host, path) = rest.split_at(slash);
    let host = host.to_ascii_lowercase();
    EMBEDS.iter().any(|(allowed, prefix)| {
        host == *allowed
            && path
                .strip_prefix(prefix)
                .and_then(|after| after.split(['?', '#']).next())
                .is_some_and(|id| {
                    !id.is_empty()
                        && id.len() <= 64
                        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                })
    })
}

#[cfg(test)]
mod rest_tests;
#[cfg(test)]
mod tests;
