//! So chữ với từ khoá: theo TỪ, không theo khúc chữ (`pod` không khớp `podcast`), không phân biệt hoa thường.
//!
//! - **Dấu:** chữ gõ không dấu khớp từ khoá có dấu. Từ khoá đặt `accents` thì trong một đoạn CÓ dấu, từ phải đúng dấu (`thuốc lá` không khớp
//!   `thuộc là`, `súng` không khớp `quả sung`); đoạn gõ hoàn toàn không dấu vẫn so không dấu. Chỗ đặt dấu thanh (`hoà` / `hòa`) không tính.
//! - **Từ loại trừ:** chỗ khớp nằm trong một cụm loại trừ của từ khoá đó thì bỏ (`cai thuốc lá`).
//! - **Khớp dài thắng:** chỗ khớp nằm gọn trong chỗ khớp dài hơn thì chỉ báo cái dài (`thuốc lá điện tử`, không báo thêm `thuốc lá`).
//! - **Theo dòng:** mỗi từ khoá báo một lần cho mỗi dòng nó xuất hiện. Dấu băm của chỗ khớp tính trên dòng đó, nên sửa một đoạn khác của bài
//!   không làm sống lại thứ đã nói không sao, còn thêm một dòng mới có từ khoá thì báo.
//! - **Chi phí** không theo số từ khoá: từ khoá nằm trong một cây theo từ, mỗi vị trí đi nhiều nhất [`WORDS_MAX`] bước. Không có biểu thức
//!   chính quy, nên không từ khoá nào làm máy quá tải.

use std::collections::{HashMap, HashSet};

use modules_common::text::fold;
use unicode_normalization::UnicodeNormalization as _;

/// Số từ nhiều nhất của một từ khoá hay cụm loại trừ.
pub(crate) const WORDS_MAX: usize = 8;
/// Chỗ khớp nhiều nhất giữ lại trong một đoạn: đủ để người xem biết, và một đoạn chữ lặp không làm danh sách phình.
const SPANS_MAX: usize = 2_000;
/// Chỗ khớp nhiều nhất được XÉT trong một đoạn, kể cả chỗ bị cụm loại trừ bỏ: xét cụm loại trừ là phần đắt nhất.
const TRIED_MAX: usize = 20_000;
/// Đoạn trích: số ký tự mỗi bên chỗ khớp.
const AROUND: usize = 50;

/// Một từ trong một đoạn chữ.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    /// Chữ thường, không dấu.
    folded: String,
    /// Chữ thường, giữ dấu, dấu thanh dồn về cuối.
    exact: String,
    start: usize,
    end: usize,
}

/// Ký tự không hiện trên màn hình, hay bị chèn giữa một từ để lách.
fn invisible(character: char) -> bool {
    matches!(character, '\u{ad}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}')
}

/// Dấu thanh gõ rời: huyền, sắc, hỏi, ngã, nặng.
fn tone(character: char) -> bool {
    matches!(character, '\u{300}' | '\u{301}' | '\u{303}' | '\u{309}' | '\u{323}')
}

fn exact(word: &str) -> String {
    let lower = word.to_lowercase();
    if lower.is_ascii() {
        return lower;
    }
    let (tones, mut letters): (Vec<char>, String) = {
        let apart: Vec<char> = lower.nfkd().collect();
        (
            apart.iter().copied().filter(|c| tone(*c)).collect(),
            apart.iter().filter(|c| !tone(**c)).collect(),
        )
    };
    letters.extend(tones);
    letters
}

/// Các từ của `text`: dãy chữ cái, chữ số, dấu gõ rời; ký tự vô hình bị bỏ qua, mọi thứ khác ngăn cách từ.
fn words(text: &str) -> Vec<Word> {
    let mut words = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut close = |open: &mut Option<(usize, String)>, end: usize| {
        if let Some((start, word)) = open.take() {
            // `nfkc`: chữ toàn chiều rộng, chữ kiểu (ｐｏｄ, 𝗽𝗼𝗱) thành chữ thường.
            let plain: String = if word.is_ascii() { word } else { word.nfkc().collect() };
            words.push(Word { folded: fold(&plain), exact: exact(&plain), start, end });
        }
    };
    for (at, character) in text.char_indices() {
        let mark = ('\u{300}'..='\u{36f}').contains(&character);
        if character.is_alphanumeric() || (mark && open.is_some()) {
            open.get_or_insert_with(|| (at, String::new())).1.push(character);
        } else if !invisible(character) {
            close(&mut open, at);
        }
    }
    close(&mut open, text.len());
    words
}

/// Dạng để so hai từ khoá có là một không: bỏ dấu, một dấu cách giữa hai từ.
pub(crate) fn key(phrase: &str) -> String {
    words(phrase).into_iter().map(|word| word.folded).collect::<Vec<_>>().join(" ")
}

pub(crate) fn word_count(phrase: &str) -> usize {
    words(phrase).len()
}

/// Một từ khoá để so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Keyword {
    pub phrase: String,
    /// Nhóm của bộ mặc định; `None`: từ của cửa hàng không xếp nhóm.
    pub group: Option<String>,
    /// So đúng dấu trong đoạn có dấu.
    pub accents: bool,
    pub except: Vec<String>,
    /// Từ của cửa hàng, không phải của bộ mặc định.
    pub own: bool,
}

/// Một từ dưới dạng số trong [`Vocabulary`]: so hai từ là so hai số. `0`: từ không có trong từ khoá nào.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Code {
    folded: u32,
    exact: u32,
}

/// Mọi từ xuất hiện trong từ khoá và cụm loại trừ.
#[derive(Default)]
struct Vocabulary {
    folded: HashMap<String, u32>,
    exact: HashMap<String, u32>,
}

impl Vocabulary {
    fn learn(&mut self, words: Vec<Word>) -> Vec<Code> {
        let number = |known: &mut HashMap<String, u32>, word: String| {
            let next = u32::try_from(known.len() + 1).unwrap_or(u32::MAX);
            *known.entry(word).or_insert(next)
        };
        let codes = words.into_iter().map(|word| Code {
            folded: number(&mut self.folded, word.folded),
            exact: number(&mut self.exact, word.exact),
        });
        codes.collect()
    }

    fn code(&self, word: &Word) -> Code {
        Code {
            folded: self.folded.get(&word.folded).copied().unwrap_or_default(),
            exact: self.exact.get(&word.exact).copied().unwrap_or_default(),
        }
    }
}

struct Entry {
    keyword: Keyword,
    key: String,
    words: Vec<Code>,
    except: Vec<Vec<Code>>,
}

#[derive(Default)]
struct Node {
    next: HashMap<u32, usize>,
    /// Từ khoá kết thúc ở đây.
    ends: Vec<usize>,
}

/// Bộ từ khoá đã dựng sẵn để so.
pub(crate) struct Matcher {
    vocabulary: Vocabulary,
    entries: Vec<Entry>,
    nodes: Vec<Node>,
}

/// Một chỗ khớp trong một đoạn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hit<'a> {
    pub keyword: &'a Keyword,
    /// Dạng [`key`] của từ khoá.
    pub key: &'a str,
    pub start: usize,
    pub end: usize,
}

impl Hit<'_> {
    /// Dòng (hay các dòng) của `text` có chỗ khớp này, bỏ khoảng trắng hai đầu.
    pub(crate) fn line<'t>(&self, text: &'t str) -> &'t str {
        let from = text[..self.start].rfind('\n').map_or(0, |at| at + 1);
        let to = text[self.end..].find('\n').map_or(text.len(), |at| self.end + at);
        text[from..to].trim()
    }
}

impl Matcher {
    pub(crate) fn new(keywords: impl IntoIterator<Item = Keyword>) -> Self {
        let mut matcher = Matcher {
            vocabulary: Vocabulary::default(),
            entries: Vec::new(),
            nodes: vec![Node::default()],
        };
        for keyword in keywords {
            let words = words(&keyword.phrase);
            // Từ khoá đã kiểm lúc lưu; bộ mặc định có test. Thứ không dùng được thì bỏ qua chứ không khớp mọi chỗ.
            if words.is_empty() || words.len() > WORDS_MAX {
                continue;
            }
            let words = matcher.vocabulary.learn(words);
            let mut at = 0;
            for word in &words {
                at = match matcher.nodes[at].next.get(&word.folded) {
                    Some(next) => *next,
                    None => {
                        let next = matcher.nodes.len();
                        matcher.nodes.push(Node::default());
                        matcher.nodes[at].next.insert(word.folded, next);
                        next
                    }
                };
            }
            matcher.nodes[at].ends.push(matcher.entries.len());
            let except = keyword.except.iter();
            let except =
                except.map(|phrase| matcher.vocabulary.learn(self::words(phrase))).collect();
            matcher.entries.push(Entry { key: key(&keyword.phrase), keyword, words, except });
        }
        matcher
    }

    /// Chỗ khớp ĐẦU TIÊN của mỗi từ khoá trong mỗi dòng của `text`, theo thứ tự trong đoạn. `allowed` chọn từ khoá nào được xét.
    pub(crate) fn hits(&self, text: &str, allowed: impl Fn(&Keyword) -> bool) -> Vec<Hit<'_>> {
        let words = words(text);
        let accented = words.iter().any(|word| word.exact != word.folded);
        let codes: Vec<Code> = words.iter().map(|word| self.vocabulary.code(word)).collect();
        let mut spans: Vec<(usize, usize, usize)> = Vec::new();
        let mut tried = 0;
        for start in 0..words.len() {
            let mut at = 0;
            for end in start..words.len().min(start + WORDS_MAX) {
                let Some(next) = self.nodes[at].next.get(&codes[end].folded) else { break };
                at = *next;
                for &entry in &self.nodes[at].ends {
                    tried += 1;
                    if allowed(&self.entries[entry].keyword)
                        && self.holds(entry, &codes, start, end + 1, accented)
                    {
                        spans.push((start, end + 1, entry));
                    }
                }
            }
            if spans.len() >= SPANS_MAX || tried >= TRIED_MAX {
                break;
            }
        }
        // Cùng chỗ bắt đầu thì chỗ dài đứng trước: chỗ nào kết thúc không quá chỗ xa nhất đã gặp là nằm gọn trong một chỗ dài hơn.
        spans.sort_by(|a, b| {
            (a.0, std::cmp::Reverse(a.1), a.2).cmp(&(b.0, std::cmp::Reverse(b.1), b.2))
        });
        let mut longest: Option<(usize, usize)> = None;
        let mut seen = HashSet::new();
        let (mut line, mut counted) = (0_usize, 0_usize);
        let mut hits = Vec::new();
        for (start, end, entry) in spans {
            let inside = longest.is_some_and(|outer| end <= outer.1 && outer != (start, end));
            if inside {
                continue;
            }
            longest = Some((start, end));
            // Chỗ bắt đầu chỉ tăng, nên đếm dấu xuống dòng tiếp từ chỗ trước.
            let at = words[start].start;
            line += text[counted..at].bytes().filter(|byte| *byte == b'\n').count();
            counted = at;
            if seen.insert((entry, line)) {
                let found = &self.entries[entry];
                hits.push(Hit {
                    keyword: &found.keyword,
                    key: &found.key,
                    start: at,
                    end: words[end - 1].end,
                });
            }
        }
        hits
    }

    /// Chỗ `start..end` (chữ không dấu đã khớp) còn khớp sau khi xét dấu và cụm loại trừ.
    fn holds(
        &self,
        entry: usize,
        words: &[Code],
        start: usize,
        end: usize,
        accented: bool,
    ) -> bool {
        let Entry { keyword, words: wanted, except, .. } = &self.entries[entry];
        let strict = keyword.accents && accented;
        if strict && !same(&words[start..end], wanted, true) {
            return false;
        }
        let length = end - start;
        !except.iter().any(|phrase| {
            // Mọi cách đặt cụm loại trừ phủ lên chỗ khớp.
            (0..=phrase.len().saturating_sub(length)).any(|offset| {
                phrase.len() >= length
                    && offset <= start
                    && words
                        .get(start - offset..start - offset + phrase.len())
                        .is_some_and(|there| same(there, phrase, strict))
            })
        })
    }
}

fn same(there: &[Code], phrase: &[Code], strict: bool) -> bool {
    there.len() == phrase.len()
        && there.iter().zip(phrase).all(|(word, wanted)| {
            if strict { word.exact == wanted.exact } else { word.folded == wanted.folded }
        })
}

/// Đoạn quanh chỗ khớp `start..end` của `text`, một dòng, `…` ở đầu nào bị cắt.
pub(crate) fn excerpt(text: &str, start: usize, end: usize) -> String {
    let from = text[..start].char_indices().rev().take(AROUND).last().map_or(start, |(at, _)| at);
    let to = text[end..].char_indices().nth(AROUND).map_or(text.len(), |(at, _)| end + at);
    let mut out = String::new();
    if from > 0 {
        out.push('…');
    }
    out.push_str(&text[from..to].split_whitespace().collect::<Vec<_>>().join(" "));
    if to < text.len() {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyword(phrase: &str, accents: bool, except: &[&str]) -> Keyword {
        Keyword {
            phrase: phrase.to_owned(),
            group: None,
            accents,
            except: except.iter().map(|phrase| (*phrase).to_owned()).collect(),
            own: true,
        }
    }

    fn found(keywords: Vec<Keyword>, text: &str) -> Vec<String> {
        let matcher = Matcher::new(keywords);
        matcher.hits(text, |_| true).iter().map(|hit| text[hit.start..hit.end].to_owned()).collect()
    }

    #[test]
    fn khop_theo_tu_khong_theo_khuc_chu() {
        let pod = || vec![keyword("pod", false, &["pod cafe"])];
        assert_eq!(found(pod(), "Nghe podcast mỗi ngày, tai nghe earpods"), Vec::<String>::new());
        assert_eq!(found(pod(), "Máy POD, dùng 1 lần"), ["POD"]);
        assert_eq!(found(pod(), "pod-system"), ["pod"]);
        assert_eq!(found(pod(), "tripod"), Vec::<String>::new());
        // Lách bằng ký tự vô hình hay chữ toàn chiều rộng.
        assert_eq!(found(pod(), "p\u{200b}od"), ["p\u{200b}od"]);
        assert_eq!(found(pod(), "ｐｏｄ"), ["ｐｏｄ"]);
    }

    #[test]
    fn khong_dau_va_dung_dau() {
        let tobacco = |accents| vec![keyword("thuốc lá", accents, &["cai thuốc lá"])];
        for accents in [false, true] {
            assert_eq!(found(tobacco(accents), "THUỐC LÁ thơm"), ["THUỐC LÁ"]);
            assert_eq!(found(tobacco(accents), "thuoc la thom"), ["thuoc la"]);
            // Dấu gõ rời.
            assert_eq!(found(tobacco(accents), "thuo\u{302}\u{301}c la\u{301}").len(), 1);
        }
        // Đoạn có dấu mà từ này sai dấu.
        assert_eq!(found(tobacco(false), "quyền thuộc là của ai"), ["thuộc là"]);
        assert_eq!(found(tobacco(true), "quyền thuộc là của ai"), Vec::<String>::new());
        assert_eq!(found(vec![keyword("súng", true, &[])], "Quả sung muối"), Vec::<String>::new());
        assert_eq!(found(vec![keyword("súng", true, &[])], "ban sung do choi"), ["sung"]);
        // Chỗ đặt dấu thanh không tính.
        assert_eq!(found(vec![keyword("ma tuý", true, &[])], "chất ma túy mới"), ["ma túy"]);
    }

    #[test]
    fn tu_loai_tru_va_khop_dai_thang() {
        let words = || {
            vec![
                keyword("thuốc lá", true, &["cai thuốc lá", "khói thuốc lá trong nhà"]),
                keyword("thuốc lá điện tử", false, &[]),
            ]
        };
        assert_eq!(found(words(), "Sách cai thuốc lá"), Vec::<String>::new());
        assert_eq!(found(words(), "sach cai thuoc la"), Vec::<String>::new());
        assert_eq!(found(words(), "lọc khói thuốc lá trong nhà"), Vec::<String>::new());
        // Bị loại trừ ở chỗ này, vẫn khớp ở chỗ khác.
        assert_eq!(found(words(), "cai thuốc lá hay mua thuốc lá"), ["thuốc lá"]);
        assert_eq!(found(words(), "thuốc lá điện tử giá rẻ"), ["thuốc lá điện tử"]);
        assert_eq!(
            found(words(), "thuốc lá điện tử và thuốc lá"),
            ["thuốc lá điện tử", "thuốc lá"]
        );
        // Mỗi từ khoá một lần mỗi dòng.
        assert_eq!(found(words(), "thuốc lá, thuốc lá, thuốc lá"), ["thuốc lá"]);
        assert_eq!(found(words(), "thuốc lá\nthơm\nthuốc lá"), ["thuốc lá", "thuốc lá"]);
        let matcher = Matcher::new(words());
        let text = "mở đầu\n  có thuốc lá nè \nkết";
        assert_eq!(matcher.hits(text, |_| true)[0].line(text), "có thuốc lá nè");
    }

    #[test]
    fn khoa_va_doan_trich() {
        assert_eq!(key("  Thuốc-Lá  ĐIỆN tử "), "thuoc la dien tu");
        assert_eq!((word_count("a b-c"), word_count(" .,! ")), (3, 0));
        let long = format!("{} pod\n mới {}", "à ".repeat(60), "ô ".repeat(60));
        let at = long.find("pod").unwrap();
        let cut = excerpt(&long, at, at + 3);
        assert!(cut.starts_with('…') && cut.ends_with('…') && cut.contains("pod mới"), "{cut}");
        assert!(cut.chars().count() <= 2 * AROUND + 5, "{cut}");
        assert_eq!(excerpt("một pod", 5, 8), "một pod");
    }

    /// Trường hợp xấu nhất mà trần số từ cho phép: mọi từ khoá, mọi cụm loại trừ và cả đoạn chữ toàn một từ lặp lại.
    #[test]
    fn tu_khoa_xau_nhat_van_nhanh() {
        let repeat = |times: usize| vec!["a"; times].join(" ");
        // Cụm loại trừ cuối cùng mới đúng: mọi chỗ khớp đều phải xét hết rồi bị bỏ, nên không chỗ nào dừng sớm.
        let mut except: Vec<String> = (0..19).map(|n| format!("{} b{n}", repeat(7))).collect();
        except.push(repeat(8));
        let except: Vec<&str> = except.iter().map(String::as_str).collect();
        let mut keywords: Vec<Keyword> =
            (1..=WORDS_MAX).map(|n| keyword(&repeat(n), true, &except)).collect();
        keywords.extend((0..492).map(|n| keyword(&format!("{} c{n}", repeat(7)), true, &except)));
        let matcher = Matcher::new(keywords);
        let text = repeat(100_000);
        let started = std::time::Instant::now();
        let hits = matcher.hits(&text, |_| true);
        assert!(hits.is_empty());
        // Rộng tay cho bản debug trên máy chậm; bản thật nhanh hơn nhiều lần.
        assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    }
}
