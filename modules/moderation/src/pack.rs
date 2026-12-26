//! Bộ từ khoá đi kèm chương trình (`pack/vn.json`): nhóm, từ khoá, từ loại trừ, gợi ý làm gì. Là DỮ LIỆU: sửa thì tăng `version`, mỗi khách
//! tự quét lại hàng đã có. Không nằm trong database; cửa hàng chỉ tắt / bật từng từ hay cả nhóm (`moderation_switch`).
//!
//! Chỉ gồm thứ bị CẤM hay sắp bị cấm bán theo gói luật của `catalog`. Hàng được bán có điều kiện (bia, sữa trẻ em, bình bú) thì không: báo cả
//! hàng đã xếp đúng nhóm là báo nhầm hàng loạt.

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use autoxide_kernel::error::Error;
use serde::Deserialize;

use crate::api::GOODS;
use crate::matcher::Keyword;

/// Theo ngôn ngữ; luôn có `vi` và `en`.
pub(crate) type Names = BTreeMap<String, String>;

const PACK: &str = include_str!("pack/vn.json");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pack {
    pub version: String,
    /// Ngày rà gần nhất.
    #[serde(rename = "reviewed")]
    pub _reviewed: String,
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PackTopic {
    Goods,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Group {
    pub code: String,
    topic: PackTopic,
    pub names: Names,
    /// Nên làm gì khi khớp.
    pub suggestion: Names,
    pub keywords: Vec<PackKeyword>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PackKeyword {
    pub code: String,
    pub phrase: String,
    /// So đúng dấu trong đoạn có dấu.
    #[serde(default)]
    pub accents: bool,
    #[serde(default)]
    pub except: Vec<String>,
}

impl Group {
    pub(crate) fn topic(&self) -> &'static str {
        match self.topic {
            PackTopic::Goods => GOODS,
        }
    }

    /// Mã để tắt / bật một từ của nhóm.
    pub(crate) fn code_of(&self, keyword: &PackKeyword) -> String {
        format!("{}.{}", self.code, keyword.code)
    }
}

impl Pack {
    pub(crate) fn group(&self, code: &str) -> Option<&Group> {
        self.groups.iter().find(|group| group.code == code)
    }

    /// `code` là một nhóm hay một từ của bộ.
    pub(crate) fn knows(&self, code: &str) -> bool {
        self.groups.iter().any(|group| {
            group.code == code || group.keywords.iter().any(|word| group.code_of(word) == code)
        })
    }

    /// Các từ còn bật, khi `off` là các mã đã tắt.
    pub(crate) fn keywords(&self, off: &HashSet<String>) -> Vec<Keyword> {
        let groups = self.groups.iter().filter(|group| !off.contains(&group.code));
        groups
            .flat_map(|group| {
                let on = group.keywords.iter().filter(|word| !off.contains(&group.code_of(word)));
                on.map(|word| Keyword {
                    phrase: word.phrase.clone(),
                    group: Some(group.code.clone()),
                    accents: word.accents,
                    except: word.except.clone(),
                    own: false,
                })
            })
            .collect()
    }
}

/// Bộ từ khoá, đọc một lần. Lỗi chỉ có khi file sai, và test của module chặn điều đó.
pub(crate) fn pack() -> Result<&'static Pack, Error> {
    static READ: OnceLock<Result<Pack, String>> = OnceLock::new();
    let read = READ.get_or_init(|| serde_json::from_str(PACK).map_err(|error| error.to_string()));
    read.as_ref().map_err(|error| Error::internal(format!("the default keywords: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matcher::{Matcher, WORDS_MAX, key, word_count};

    #[test]
    fn bo_tu_khoa_dung_dang() {
        let pack = pack().unwrap();
        let (mut codes, mut keys) = (HashSet::new(), HashSet::new());
        for group in &pack.groups {
            assert!(codes.insert(group.code.clone()), "{}", group.code);
            for names in [&group.names, &group.suggestion] {
                let languages: Vec<&str> = names.keys().map(String::as_str).collect();
                assert_eq!(languages, ["en", "vi"], "{}", group.code);
            }
            for word in &group.keywords {
                let code = group.code_of(word);
                assert!(codes.insert(code.clone()), "{code}");
                assert!(
                    code.chars().all(|c| c.is_ascii_alphanumeric() || "-.".contains(c)),
                    "{code}"
                );
                // Hai nhóm cùng một từ thì một chỗ khớp báo hai lần.
                assert!(keys.insert(key(&word.phrase)), "{}", word.phrase);
                for phrase in word.except.iter().chain([&word.phrase]) {
                    assert!((1..=WORDS_MAX).contains(&word_count(phrase)), "{phrase}");
                }
                // Cụm loại trừ không chứa từ khoá thì không bao giờ có tác dụng.
                for phrase in &word.except {
                    let inside = format!(" {} ", key(phrase));
                    assert!(
                        inside.contains(&format!(" {} ", key(&word.phrase))),
                        "{code}: {phrase}"
                    );
                }
            }
        }
    }

    /// Tên hàng thật ngoài đời: thứ phải báo và thứ không được báo.
    #[test]
    fn bao_dung_thu_can_bao() {
        let matcher = Matcher::new(pack().unwrap().keywords(&HashSet::new()));
        let groups = |text: &str| -> Vec<String> {
            matcher
                .hits(text, |_| true)
                .iter()
                .filter_map(|hit| hit.keyword.group.clone())
                .collect()
        };
        for (text, group) in [
            ("Thuốc lá điện tử dùng 1 lần 6000 hơi", "e-cigarettes"),
            ("THUOC LA DIEN TU chinh hang", "e-cigarettes"),
            ("Pod 1 lần vị nho", "e-cigarettes"),
            ("Túi ngậm nicotine vị bạc hà", "nicotine-pouch-shisha"),
            ("Tui ngam vi bac ha", "nicotine-pouch-shisha"),
            ("Bình shisha mini", "nicotine-pouch-shisha"),
            ("Tinh dầu salt nic 30ml", "tobacco-materials"),
            ("Bật lửa hình bao thuốc", "tobacco-imitations"),
            ("Kẹo thuốc lá tuổi thơ", "tobacco-imitations"),
            ("Thuốc lá thơm", "tobacco"),
            ("Bóng cười kèm bình", "laughing-gas"),
            ("Vòng tay ngà voi thật", "wildlife"),
        ] {
            assert_eq!(groups(text), [group], "{text}");
        }
        for text in [
            "Tai nghe nghe podcast chống ồn",
            "Viên pod giặt xả hương hoa",
            "Áo sơ mi màu ngà voi",
            "Sách: Cách cai thuốc lá trong 30 ngày",
            "Máy lọc khói thuốc lá",
            "Gạt tàn thuốc lá bằng gốm",
            "Quả sung muối",
            "Bản quyền thuộc là của tác giả",
            "Ấm đun nước siêu tốc",
            "Tripod chụp ảnh",
            "Bút hút chân không gắp linh kiện",
            "Kẹo dẻo hình gấu",
        ] {
            assert_eq!(groups(text), Vec::<String>::new(), "{text}");
        }
    }

    #[test]
    fn tat_ca_nhom_hay_tung_tu() {
        let pack = pack().unwrap();
        let all = pack.keywords(&HashSet::new()).len();
        let group = pack.group("tobacco").unwrap().keywords.len();
        assert_eq!(pack.keywords(&HashSet::from(["tobacco".to_owned()])).len(), all - group);
        assert_eq!(pack.keywords(&HashSet::from(["tobacco.cigar".to_owned()])).len(), all - 1);
        assert!(pack.knows("tobacco") && pack.knows("tobacco.cigar") && !pack.knows("cigar"));
    }
}
