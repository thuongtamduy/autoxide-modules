//! Phần dùng chung của mọi việc: từ khoá đang có hiệu lực của khách, và so một bản ghi với chúng.

use std::collections::HashSet;
use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Outbox;
use autoxide_kernel::job::JobQueue;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::unstable::content::ContentRecord;

use crate::ai::Ai;
use crate::ai::prompt::{self, AiFinding, Verdict, matching};
use crate::entity::{KeywordRow, State, SwitchedOff};
use crate::matcher::{self, Keyword, Matcher, excerpt};
use crate::pack::{Names, Pack, pack};
use crate::registry::{Known, Registry};

/// Chỗ khớp nhiều nhất của một bản ghi. Quá số này thì phần sau không được kể, theo thứ tự cố định nên lần nào cũng như nhau.
const FINDINGS_MAX: usize = 500;

/// MỌI luật nằm ở các khối `impl` của kiểu này (`check.rs`, `items.rs`, `keywords.rs`, `rescan.rs`); REST và MCP gọi chung.
pub(crate) struct ModerationService {
    pub(crate) registry: Arc<Registry>,
    pub(crate) outbox: Outbox,
    pub(crate) jobs: JobQueue,
    pub(crate) ai: Ai,
}

/// Từ khoá đang có hiệu lực của một khách.
pub(crate) struct Rules {
    pub matcher: Matcher,
    pub revision: i64,
    /// Mã các nhóm, các từ mặc định đã tắt.
    pub off: HashSet<String>,
}

/// Một chỗ khớp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Finding {
    pub field: &'static str,
    pub locale: Option<String>,
    /// Từ khoá như người ta gõ.
    pub keyword: String,
    pub group: Option<String>,
    pub own: bool,
    /// Chữ trong bản ghi, đúng như nó được gõ.
    pub matched: String,
    pub excerpt: String,
    /// Dấu băm của (bản ghi, trường, ngôn ngữ, từ khoá, cả dòng chữ): một trong các thứ đó đổi thì là chỗ khớp khác.
    pub mark: String,
    /// Dấu mà AI sẽ có nếu nó báo đúng dòng này, đúng nhóm này (`ai/prompt.rs`); `None` khi từ khoá không xếp nhóm.
    pub ai_mark: Option<String>,
}

impl ModerationService {
    pub(crate) async fn rules(&self, tenant: &TenantContext) -> Result<Rules, Error> {
        let pack = pack()?;
        let read = tenant.db().read_latest();
        // Đọc `revision` TRƯỚC từ khoá: từ khoá đổi giữa hai câu thì `revision` cũ hơn từ khoá, và bên ghi thấy nó đã đổi (`check.rs`).
        let state = read.find::<State>().one().await?;
        let off = read.find::<SwitchedOff>().all().await?;
        let off: HashSet<String> = off.into_iter().map(|row| row.code).collect();
        let own = read.find::<KeywordRow>();
        let own = own.order_asc(KeywordRow::PHRASE_KEY).all().await?;
        // Cửa hàng khai lại một từ có sẵn (để thêm cụm loại trừ, đổi nhóm) thì bản của cửa hàng thay bản có sẵn.
        let redefined: HashSet<&str> = own.iter().map(|row| row.phrase_key.as_str()).collect();
        let mut keywords = pack.keywords(&off);
        keywords.retain(|keyword| !redefined.contains(matcher::key(&keyword.phrase).as_str()));
        // Tắt bản của cửa hàng là không tìm từ đó nữa, không phải trả lại bản có sẵn.
        for row in own.into_iter().filter(|row| row.enabled) {
            keywords.push(Keyword {
                except: row.except()?,
                phrase: row.phrase,
                group: row.group_code,
                accents: row.match_accents,
                own: true,
            });
        }
        Ok(Rules {
            matcher: Matcher::new(keywords),
            revision: state.map_or(0, |state| state.revision),
            off,
        })
    }

    /// `revision` hiện tại; khác lúc đọc từ khoá thì kết quả vừa tính đã cũ.
    pub(crate) async fn revision(&self, tenant: &TenantContext) -> Result<i64, Error> {
        let state = tenant.db().read_latest().find::<State>().one().await?;
        Ok(state.map_or(0, |state| state.revision))
    }
}

/// Mọi chỗ khớp của `record`, theo thứ tự các đoạn chữ của nó.
pub(crate) fn findings(
    known: Known<'_>,
    record: &ContentRecord,
    matcher: &Matcher,
) -> Result<Vec<Finding>, Error> {
    let pack = pack()?;
    let mut found = Vec::new();
    for text in record.texts.iter().filter(|text| known.reads(text.field)) {
        for hit in matcher.hits(&text.text, |keyword| looked_for(known, pack, keyword)) {
            if found.len() == FINDINGS_MAX {
                return Ok(found);
            }
            let locale = text.locale.as_deref().unwrap_or_default();
            // Băm cả ID bản ghi: không ai nhìn dấu băm mà biết hai bản ghi có cùng một dòng chữ.
            let line = hit.line(&text.text);
            let mark =
                sha256(&format!("{}\n{}\n{locale}\n{}\n{line}", record.id, text.field, hit.key));
            let group = hit.keyword.group.as_deref();
            let ai_mark = group.map(|group| {
                prompt::mark(record.id, text.field, text.locale.as_deref(), group, line)
            });
            found.push(Finding {
                field: text.field,
                locale: text.locale.clone(),
                keyword: hit.keyword.phrase.clone(),
                group: hit.keyword.group.clone(),
                own: hit.keyword.own,
                matched: text.text[hit.start..hit.end].to_owned(),
                excerpt: excerpt(&text.text, hit.start, hit.end),
                mark,
                ai_mark,
            });
        }
    }
    Ok(found)
}

/// Tên của nhóm `code` và việc nên làm. Không có nhóm (từ khoá của cửa hàng), hay nhóm không còn trong bộ mặc định: lời chung.
pub(crate) fn advice(pack: &Pack, code: Option<&str>) -> (Names, Names) {
    if let Some(group) = code.and_then(|code| pack.group(code)) {
        return (group.names.clone(), group.suggestion.clone());
    }
    let names = |vi: &str, en: &str| {
        Names::from([("vi".to_owned(), vi.to_owned()), ("en".to_owned(), en.to_owned())])
    };
    (
        names("Từ khoá của cửa hàng", "Keywords of the shop"),
        names(
            "Xem lại nội dung: sửa chữ nếu không nên có từ này, hay đánh dấu không sao.",
            "Look at the text: change it if these words should not be there, or mark it as fine.",
        ),
    )
}

/// Loại bản ghi này có tìm thứ mà từ khoá nói tới không. Từ của cửa hàng không xếp nhóm thì tìm ở mọi nơi.
fn looked_for(known: Known<'_>, pack: &Pack, keyword: &Keyword) -> bool {
    match keyword.group.as_deref().and_then(|code| pack.group(code)) {
        Some(group) => known.looks_for(group.topic()),
        None => true,
    }
}

/// Mọi thứ tìm thấy ở một bản ghi: chỗ từ khoá khớp, và chỗ AI đã báo mà nay vẫn còn nguyên.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub words: Vec<Finding>,
    pub ai: Vec<AiFinding>,
}

impl Found {
    pub(crate) fn of(
        known: Known<'_>,
        record: &ContentRecord,
        rules: &Rules,
        verdicts: &[Verdict],
    ) -> Result<Self, Error> {
        let words = findings(known, record, &rules.matcher)?;
        let ai = matching(known, record, verdicts, &rules.off, &words);
        Ok(Found { words, ai })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.words.is_empty() && self.ai.is_empty()
    }
}

/// Các dấu được bỏ qua khi một người nói `found` là không sao: kèm dấu mà AI có thể đã báo cho đúng những dòng đó. Từ khoá tắt đi thì điều AI nói về
/// cùng dòng, cùng nhóm lộ ra, và người đó đã xem nó rồi.
pub(crate) fn accepted(found: &Found) -> Vec<String> {
    let mut marks = marks(found);
    marks.extend(found.words.iter().filter_map(|finding| finding.ai_mark.clone()));
    marks.sort_unstable();
    marks.dedup();
    marks
}

/// Dấu băm của các chỗ tìm thấy, đã sắp, không trùng.
pub(crate) fn marks(found: &Found) -> Vec<String> {
    let words = found.words.iter().map(|finding| finding.mark.clone());
    let ai = found.ai.iter().map(|finding| finding.mark.clone());
    let mut marks: Vec<String> = words.chain(ai).collect();
    marks.sort_unstable();
    marks.dedup();
    marks
}
