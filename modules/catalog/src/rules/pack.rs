//! Gói luật đi kèm chương trình: nhóm hàng, nội dung bắt buộc, giấy tờ, câu cảnh báo, tuổi, cấm bán; mỗi quy tắc có nguồn (văn bản,
//! điều) và ngày hiệu lực. Nội dung là DỮ LIỆU: `pack/vn.json` và `pack/vn-labels.json` (69 nhóm nhãn, nguyên văn). File này chỉ đọc
//! và kiểm chúng; luật đổi thì sửa hai file JSON đó, tăng `version`, không sửa code.
//!
//! Gói không nằm trong database và không có đường nào sửa hay tắt từng quy tắc: người vận hành chỉ xếp danh mục vào nhóm và THÊM quy
//! tắc của mình (`service.rs`).

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use autoxide_kernel::error::Error;
use autoxide_kernel::time::Date;
use serde::{Deserialize, Serialize};

/// Tên theo ngôn ngữ; luôn có `vi` và `en`.
pub(crate) type Names = BTreeMap<String, String>;

/// Mã các nội dung nhãn mà `api::SaleConditions` nêu riêng; gói phải có chúng.
pub(crate) const ORIGIN: &str = "xuat-xu";
pub(crate) const RESPONSIBLE_NAME: &str = "don-vi-chiu-trach-nhiem";
pub(crate) const RESPONSIBLE_ADDRESS: &str = "dia-chi-chiu-trach-nhiem";

const LAW: &str = include_str!("pack/vn.json");
const LABELS: &str = include_str!("pack/vn-labels.json");

/// Văn bản làm căn cứ.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Source {
    pub code: String,
    pub title: String,
    /// Nơi đọc văn bản.
    pub url: String,
    pub read: ReadFrom,
}

/// Đã đọc bản nào của văn bản. Bản chép chưa đối chiếu bản gốc phải nói ra: người vận hành biết quy tắc nào cần soát lại.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReadFrom {
    /// Công báo, bản ký số, cổng của Chính phủ hay bộ.
    Original,
    /// Bản chép toàn văn, chưa đối chiếu.
    Copy,
}

/// Một nội dung nhãn, là một thuộc tính (K1) mang mã này.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Field {
    pub code: String,
    pub names: Names,
}

/// Loại giấy tờ.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DocumentKind {
    pub code: String,
    pub names: Names,
    /// `true`: giấy của cơ sở kinh doanh, một tờ dùng cho mọi hàng của nút.
    #[serde(default)]
    pub of_business: bool,
    /// Luật buộc nêu giấy cấp cho ai.
    #[serde(default)]
    pub needs_holder: bool,
    /// Luật buộc nêu ngày cấp.
    #[serde(default)]
    pub needs_issue_date: bool,
}

/// Lý do luật miễn ghi nhãn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exemption {
    pub code: String,
    pub names: Names,
    pub source: String,
    pub article: String,
}

/// Quy tắc đòi gì.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Require {
    /// Thuộc tính mang một trong các mã này phải có giá trị.
    Attribute {
        fields: Vec<String>,
    },
    /// Câu phải hiện cho người mua. Trang công khai trả sẵn nên không bao giờ thiếu.
    Statement {
        texts: Names,
    },
    Document {
        kind: String,
        /// Người mua thấy số, nơi cấp, ngày. Không bao giờ thấy file.
        #[serde(default)]
        public: bool,
    },
    MinAge {
        years: i32,
    },
    /// Người xem khai tên, tuổi trước khi thấy hay tìm thấy hàng trên mạng.
    AgeDeclaration,
    /// Bán trên mạng không nhận tiền mặt.
    NoCash,
    MaxPerOrder {
        quantity: i64,
    },
    /// Cấm bán; `online_only`: chỉ cấm bán trên mạng.
    ///
    /// `no_display`: cũng không được trưng bày trên mạng (`display.rs`).
    Ban {
        #[serde(default)]
        online_only: bool,
        #[serde(default)]
        no_display: bool,
    },
    /// Phải có hình của hàng.
    Picture,
    /// Danh mục phải nằm trong một trong các nhóm này nữa: nhóm cha quá rộng để biết luật nào áp dụng.
    OneOf {
        groups: Vec<String>,
    },
}

impl Require {
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Require::Attribute { .. } => "attribute",
            Require::Statement { .. } => "statement",
            Require::Document { .. } => "document",
            Require::MinAge { .. } => "min_age",
            Require::AgeDeclaration => "age_declaration",
            Require::NoCash => "no_cash",
            Require::MaxPerOrder { .. } => "max_per_order",
            Require::Ban { .. } => "ban",
            Require::Picture => "picture",
            Require::OneOf { .. } => "one_of",
        }
    }
}

/// Một quy tắc của gói.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LawRule {
    pub code: String,
    pub source: String,
    pub article: String,
    /// Tóm tắt nội dung, theo ngôn ngữ.
    pub names: Names,
    /// Áp dụng từ ngày này (giờ Việt Nam). Chặn sớm hơn luật thì `names`, `article` phải nói luật có hiệu lực ngày nào.
    pub from: Date,
    /// Tới hết ngày này; vắng: chưa có hạn.
    #[serde(default)]
    pub to: Option<Date>,
    /// Hàng được miễn ghi nhãn thì bỏ quy tắc này.
    #[serde(default)]
    pub label: bool,
    pub require: Require,
}

/// Một nội dung của một nhóm nhãn, nguyên văn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LabelItem {
    pub point: String,
    pub text: String,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub when: When,
    /// Cụm từ cố định phải ghi.
    #[serde(default)]
    pub statement: Option<String>,
}

/// Khi nào một nội dung nhãn là bắt buộc trên trang bán.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum When {
    #[default]
    Always,
    /// Chỉ khi hàng có nó ("nếu có", "đối với…"): máy không biết, nên nhắc chứ không chặn.
    IfAny,
    /// Riêng từng lô hay từng chiếc (ngày sản xuất, hạn dùng, số lô, số khung): bán trên mạng không phải công khai (Điều 41 khoản 5
    /// điểm a).
    PerItem,
    /// Tên hàng: sản phẩm nào cũng có.
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelGroup {
    code: String,
    number: i32,
    names: Names,
    items: Vec<LabelItem>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Labels {
    source: String,
    /// Phụ lục chứa các nhóm.
    annex: String,
    from: Date,
    fields: Vec<Field>,
    groups: Vec<LabelGroup>,
}

/// Một nhóm hàng của gói, để xếp danh mục vào.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Group {
    pub code: String,
    /// Số thứ tự trong phụ lục nhãn; vắng: nhóm do luật chuyên ngành đặt ra.
    #[serde(default)]
    pub number: Option<i32>,
    pub names: Names,
    /// Có mặt trong nhóm này là đã xong việc xếp nhóm nhãn.
    #[serde(default)]
    pub classifies: bool,
    /// Gồm mọi quy tắc của các nhóm này nữa.
    #[serde(default)]
    pub includes: Vec<String>,
    #[serde(default)]
    pub rules: Vec<LawRule>,
    #[serde(skip)]
    pub items: Vec<LabelItem>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Law {
    version: String,
    reviewed: String,
    sources: Vec<Source>,
    /// Nội dung mà luật chuyên ngành đòi thêm, ngoài các trường của nhãn.
    fields: Vec<Field>,
    document_kinds: Vec<DocumentKind>,
    exemptions: Vec<Exemption>,
    /// Áp cho mọi hàng hoá hữu hình.
    goods: Vec<LawRule>,
    /// Đòi hàng hữu hình phải thuộc một nhóm nhãn.
    classification: LawRule,
    /// Quy tắc thêm cho một nhóm nhãn, theo mã nhóm.
    label_extras: BTreeMap<String, Vec<LawRule>>,
    groups: Vec<Group>,
}

/// Cả gói, đã kiểm.
#[derive(Debug)]
pub(crate) struct Pack {
    pub version: String,
    pub reviewed: String,
    pub sources: Vec<Source>,
    pub fields: Vec<Field>,
    pub document_kinds: Vec<DocumentKind>,
    pub exemptions: Vec<Exemption>,
    pub goods: Vec<LawRule>,
    pub classification: LawRule,
    /// Nhóm nhãn theo số, rồi nhóm của luật chuyên ngành.
    pub groups: Vec<Group>,
}

impl Pack {
    pub(crate) fn group(&self, code: &str) -> Option<&Group> {
        self.groups.iter().find(|group| group.code == code)
    }

    pub(crate) fn source(&self, code: &str) -> Option<&Source> {
        self.sources.iter().find(|source| source.code == code)
    }

    pub(crate) fn field(&self, code: &str) -> Option<&Field> {
        self.fields.iter().find(|field| field.code == code)
    }

    pub(crate) fn document_kind(&self, code: &str) -> Option<&DocumentKind> {
        self.document_kinds.iter().find(|kind| kind.code == code)
    }

    pub(crate) fn exemption(&self, code: &str) -> Option<&Exemption> {
        self.exemptions.iter().find(|one| one.code == code)
    }

    /// Các nhóm `codes` cùng mọi nhóm chúng gồm, mỗi nhóm một lần, theo thứ tự của gói.
    pub(crate) fn with_included<'a>(
        &'a self,
        codes: impl IntoIterator<Item = &'a str>,
    ) -> Vec<&'a Group> {
        let mut wanted: HashSet<&str> = codes.into_iter().collect();
        // Nhóm được gồm không gồm nhóm khác nữa (`problems` kiểm), nên một lượt là đủ.
        for group in self.groups.iter().filter(|group| !group.includes.is_empty()) {
            if wanted.contains(group.code.as_str()) {
                wanted.extend(group.includes.iter().map(String::as_str));
            }
        }
        self.groups.iter().filter(|group| wanted.contains(group.code.as_str())).collect()
    }

    fn read(law: &str, labels: &str) -> Result<Pack, String> {
        let law: Law = serde_json::from_str(law).map_err(|error| format!("vn.json: {error}"))?;
        let labels: Labels =
            serde_json::from_str(labels).map_err(|error| format!("vn-labels.json: {error}"))?;
        let mut extras = law.label_extras;
        let of_label = labels.groups.into_iter().map(|group| {
            let mut rules = label_rules(&labels.source, &labels.annex, labels.from, &group);
            rules.extend(extras.remove(&group.code).unwrap_or_default());
            Group {
                code: group.code,
                number: Some(group.number),
                names: group.names,
                classifies: true,
                includes: Vec::new(),
                rules,
                items: group.items,
            }
        });
        let mut groups: Vec<Group> = of_label.collect();
        groups.extend(law.groups);
        let pack = Pack {
            version: law.version,
            reviewed: law.reviewed,
            sources: law.sources,
            fields: labels.fields.into_iter().chain(law.fields).collect(),
            document_kinds: law.document_kinds,
            exemptions: law.exemptions,
            goods: law.goods,
            classification: law.classification,
            groups,
        };
        let mut problems = pack.problems();
        problems.extend(extras.keys().map(|code| format!("label_extras: no group `{code}`")));
        if problems.is_empty() { Ok(pack) } else { Err(problems.join("; ")) }
    }

    /// Mọi chỗ trỏ tới thứ không có, trùng mã, thiếu tên. Gói sai thì chương trình không khởi động.
    fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        let mut seen = HashSet::new();
        let mut unique = |kind: &str, code: &str, problems: &mut Vec<String>| {
            if !seen.insert(format!("{kind}:{code}")) {
                problems.push(format!("{kind} `{code}` twice"));
            }
        };
        let named = |names: &Names| ["vi", "en"].iter().all(|one| names.contains_key(*one));
        for source in &self.sources {
            unique("source", &source.code, &mut problems);
        }
        for field in &self.fields {
            unique("field", &field.code, &mut problems);
            if field.code.len() > 30 || !named(&field.names) {
                problems.push(format!("field `{}`: code too long or names missing", field.code));
            }
        }
        for code in [ORIGIN, RESPONSIBLE_NAME, RESPONSIBLE_ADDRESS] {
            if self.field(code).is_none() {
                problems.push(format!("no field `{code}`"));
            }
        }
        for kind in &self.document_kinds {
            unique("document kind", &kind.code, &mut problems);
            if !named(&kind.names) {
                problems.push(format!("document kind `{}`: names missing", kind.code));
            }
        }
        for one in &self.exemptions {
            unique("exemption", &one.code, &mut problems);
            if !named(&one.names) || self.source(&one.source).is_none() || one.code.len() > 40 {
                problems.push(format!("exemption `{}`: names or source", one.code));
            }
        }
        for group in &self.groups {
            unique("group", &group.code, &mut problems);
            if !named(&group.names) || group.code.len() > 60 {
                problems.push(format!("group `{}`: names missing or code too long", group.code));
            }
            let nested =
                |code: &String| self.group(code).is_none_or(|one| !one.includes.is_empty());
            if group.includes.iter().any(nested) {
                problems.push(format!("group `{}`: includes", group.code));
            }
            let unknown = |code: &&String| self.field(code).is_none();
            let mut fields = group.items.iter().flat_map(|item| &item.fields);
            if let Some(code) = fields.find(unknown) {
                problems.push(format!("group `{}`: no field `{code}`", group.code));
            }
        }
        let of_groups = self.groups.iter().flat_map(|group| &group.rules);
        for rule in self.goods.iter().chain([&self.classification]).chain(of_groups) {
            unique("rule", &rule.code, &mut problems);
            if self.source(&rule.source).is_none() || !named(&rule.names) {
                problems.push(format!("rule `{}`: source or names", rule.code));
            }
            let known = match &rule.require {
                Require::Attribute { fields } => {
                    !fields.is_empty() && fields.iter().all(|code| self.field(code).is_some())
                }
                Require::Statement { texts } => texts.contains_key("vi"),
                Require::Document { kind, .. } => self.document_kind(kind).is_some(),
                Require::OneOf { groups } => groups.iter().all(|code| self.group(code).is_some()),
                Require::MinAge { years } => (1..=100).contains(years),
                Require::MaxPerOrder { quantity } => *quantity > 0,
                Require::Ban { .. }
                | Require::Picture
                | Require::AgeDeclaration
                | Require::NoCash => true,
            };
            if !known {
                problems.push(format!("rule `{}`: what it requires", rule.code));
            }
        }
        problems
    }
}

/// Nội dung nhãn bắt buộc của một nhóm, mỗi trường hay mỗi cụm từ một quy tắc.
fn label_rules(source: &str, annex: &str, from: Date, group: &LabelGroup) -> Vec<LawRule> {
    let mut rules = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for item in group.items.iter().filter(|item| item.when == When::Always) {
        // Phụ lục có nhóm in hai điểm "d".
        let count = counts.entry(&item.point).and_modify(|count| *count += 1).or_insert(1);
        let at = if *count > 1 { format!("{}{count}", item.point) } else { item.point.clone() };
        let rule = |code: String, require: Require| LawRule {
            code,
            source: source.to_owned(),
            article: format!("{annex}, nhóm {}, điểm {}", group.number, item.point),
            // Nguyên văn tiếng Việt; bản tiếng Anh của luật không có nên không tự dịch ở đây.
            names: ["vi", "en"].map(|locale| (locale.to_owned(), item.text.clone())).into(),
            from,
            to: None,
            label: true,
            require,
        };
        for field in &item.fields {
            let require = Require::Attribute { fields: vec![field.clone()] };
            rules.push(rule(format!("{}-{at}-{field}", group.code), require));
        }
        if let Some(statement) = &item.statement {
            let texts = Names::from([("vi".to_owned(), statement.clone())]);
            rules.push(rule(format!("{}-{at}", group.code), Require::Statement { texts }));
        }
    }
    rules
}

/// Gói luật Việt Nam. Đọc một lần; `rules::start` gọi lúc khởi động nên gói hỏng thì chương trình không chạy.
pub(crate) fn law() -> Result<&'static Pack, Error> {
    static PACK: OnceLock<Result<Pack, String>> = OnceLock::new();
    let read = PACK.get_or_init(|| Pack::read(LAW, LABELS));
    read.as_ref().map_err(|problem| Error::internal(format!("the law pack is broken: {problem}")))
}
