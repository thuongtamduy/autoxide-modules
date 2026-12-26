//! Đọc chuyên mục / thẻ hàng loạt cho module khác (`content::api::Content::terms` / `children_of_categories`): có giới
//! hạn, số truy vấn không tăng theo số id hỏi. Không xét quyền (module khác gọi, không phải người dùng); chỉ trong khách.
//!
//! Luật "chuyên mục hiện trên website" (cây con của nó có bài đang đăng thấy được) nằm ở đây, MỘT chỗ cho cả menu
//! (`children_of_categories`), trang chuyên mục và danh sách / feed lọc theo chuyên mục (`public.rs`): [`live_posts`],
//! [`carries_live_post`] và cây theo `parent_id` sâu tối đa [`MAX_DEPTH`] cấp ([`subtree`] đi xuống, [`live_categories`]
//! đi ngược lên).
//!
//! `locales` ở mọi hàm là ngôn ngữ ĐANG BẬT của khách khớp với ngôn ngữ được hỏi (`Locales::matching`): thứ trả ra là để
//! hiện trên website, nên ngôn ngữ đã tắt không có gì, như ở endpoint công khai.

use std::collections::{BTreeSet, HashMap, HashSet};

use autoxide_kernel::db::{AcceptedBy, Cond, Queries, Sub, Tenant, TenantRead};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::public::PublishedListing;
use crate::restrictions::shown;
use crate::service::EntryKind;
use crate::terms::texts_of;
use crate::terms_model::{EntryTerm, MAX_DEPTH, Term, TermKind, TermText};

const IDS_PER_QUERY: usize = 500;
/// Số con tối đa trả cho mỗi cha.
const CHILDREN_MAX: u32 = 50;
/// Số chuyên mục có bài đang đăng đọc tối đa mỗi lần hỏi (cũ trước): trần bộ nhớ, xa trên mọi website thật.
const LIVE_MAX: u64 = 10_000;
/// Số chuyên mục tối đa của một cây con (gần gốc trước): trần số tham số của câu truy vấn bài, xa trên mọi website thật.
const SUBTREE_MAX: usize = 10_000;

/// Bản dịch của term trong một ngôn ngữ của `locales`.
fn text_in<'a>(texts: &'a [TermText], locales: &[String]) -> Option<&'a TermText> {
    texts.iter().find(|text| locales.contains(&text.locale))
}

fn info(term: &Term, text: &TermText) -> crate::api::TermInfo {
    crate::api::TermInfo {
        id: term.id,
        kind: term.kind.clone(),
        locale: text.locale.clone(),
        name: text.name.clone(),
        slug: text.slug.clone(),
        parent_id: term.parent_id,
        org_id: term.org_id,
    }
}

/// Term trong `ids` có tên ở `locales`, theo thứ tự id. Id lặp tính một lần; hai truy vấn mỗi 500 id.
pub(crate) async fn terms_in_locale(
    tenant: &TenantContext,
    ids: &[Uuid],
    locales: &[String],
) -> Result<Vec<crate::api::TermInfo>, Error> {
    let mut found = Vec::new();
    if locales.is_empty() {
        return Ok(found);
    }
    let mut unique: Vec<Uuid> = ids.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    unique.sort_unstable();
    for chunk in unique.chunks(IDS_PER_QUERY) {
        let terms = tenant
            .db()
            .read()
            .find::<Term>()
            .filter(Term::ID.is_in(chunk.to_vec()))
            .order_asc(Term::ID)
            .all()
            .await?;
        let ids: Vec<Uuid> = terms.iter().map(|term| term.id).collect();
        let texts = texts_of(tenant, &ids, false).await?;
        for term in &terms {
            if let Some(text) = texts.get(&term.id).and_then(|all| text_in(all, locales)) {
                found.push(info(term, text));
            }
        }
    }
    Ok(found)
}

/// Chuyên mục con trực tiếp của các chuyên mục `parent_ids` có tên ở `locales` và có bài viết đang đăng trong cây con của
/// nó, theo cha rồi cũ trước, tối đa `limit_per_parent` (1–50) mỗi cha. `units`: chỉ chuyên mục và bài của các nút này.
///
/// Đi từ các chuyên mục có bài ngược lên cha, không đi từ `parent_ids` xuống: chuyên mục trống không bao giờ được đọc nên
/// không chiếm chỗ trong giới hạn nào. Số truy vấn chỉ phụ thuộc độ sâu của cây: một cho chuyên mục có bài, tối đa
/// `MAX_DEPTH - 1` lần đọc cha, một cho tên.
pub(crate) async fn children_of_categories(
    tenant: &TenantContext,
    parent_ids: &[Uuid],
    locales: &[String],
    limit_per_parent: u32,
    units: Option<&[Uuid]>,
) -> Result<Vec<crate::api::TermInfo>, Error> {
    if parent_ids.is_empty() || locales.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: HashSet<Uuid> = parent_ids.iter().copied().collect();
    let mut children: Vec<Term> = live_categories(&tenant.db().read(), locales, units)
        .await?
        .into_iter()
        .filter(|term| term.parent_id.is_some_and(|parent| wanted.contains(&parent)))
        .filter(|term| units.is_none_or(|units| units.contains(&term.org_id)))
        .collect();
    children.sort_by_key(|term| (term.parent_id, term.id));
    let ids: Vec<Uuid> = children.iter().map(|term| term.id).collect();
    let texts = texts_of(tenant, &ids, false).await?;
    let limit = limit_per_parent.clamp(1, CHILDREN_MAX) as usize;
    let mut shown: HashMap<Uuid, usize> = HashMap::new();
    let mut found = Vec::new();
    for term in &children {
        let Some(parent) = term.parent_id else { continue };
        let Some(text) = texts.get(&term.id).and_then(|all| text_in(all, locales)) else {
            continue;
        };
        let count = shown.entry(parent).or_default();
        if *count < limit {
            *count += 1;
            found.push(info(term, text));
        }
    }
    Ok(found)
}

/// Mọi chuyên mục mà cây con của nó (chính nó và các cấp dưới) có ít nhất một bài viết đang đăng ở `locales`, thuộc `units`.
pub(crate) async fn live_categories(
    read: &TenantRead<'_>,
    locales: &[String],
    units: Option<&[Uuid]>,
) -> Result<Vec<Term>, Error> {
    // Có bài gắn trực tiếp. Duyệt chuyên mục theo index `(tenant_id, kind, id)`; mỗi chuyên mục dò bảng nối theo index
    // `(tenant_id, term_id, entry_id)` rồi bản đã đăng theo khoá chính, dừng ở bài đầu tiên thấy được (PostgreSQL có thể
    // chọn ghép băm khi hầu hết chuyên mục đều có bài).
    let mut live = read
        .find::<Term>()
        .filter(Term::KIND.eq(TermKind::Category.as_str().to_owned()))
        .filter(carries_live_post(read, locales, units))
        .order_asc(Term::ID)
        .limit(LIVE_MAX)
        .all()
        .await?;
    if live.len() as u64 >= LIVE_MAX {
        tracing::warn!(
            limit = LIVE_MAX,
            "too many categories with published posts; the newest are left out"
        );
    }
    // Rồi lên từng cấp: cha của chuyên mục có bài cũng là có bài. Cây có trần độ sâu nên số vòng có trần, kể cả khi dữ liệu
    // hỏng thành vòng.
    let mut seen: HashSet<Uuid> = live.iter().map(|term| term.id).collect();
    let mut parents = missing_parents(&live, &seen);
    for _ in 1..MAX_DEPTH {
        if parents.is_empty() {
            break;
        }
        let level = read.find::<Term>().filter(Term::ID.is_in(parents)).all().await?;
        seen.extend(level.iter().map(|term| term.id));
        parents = missing_parents(&level, &seen);
        live.extend(level);
    }
    Ok(live)
}

/// Cha của `terms` chưa có trong `seen`, mỗi cha một lần.
fn missing_parents(terms: &[Term], seen: &HashSet<Uuid>) -> Vec<Uuid> {
    let parents: HashSet<Uuid> =
        terms.iter().filter_map(|term| term.parent_id).filter(|id| !seen.contains(id)).collect();
    parents.into_iter().collect()
}

/// `root` và mọi chuyên mục dưới nó (thẻ không có con nên chỉ có chính nó).
///
/// Luôn đúng `MAX_DEPTH - 1` truy vấn, mỗi cấp một, kể cả khi cấp đó rỗng hay `root` không tồn tại: số truy vấn không
/// phụ thuộc số chuyên mục, và trang chuyên mục chỉ có bản nháp không khác slug không có.
pub(crate) async fn subtree<D: Queries + Sync>(read: &D, root: Uuid) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut found = vec![root];
    let mut seen = HashSet::from([root]);
    let mut level = vec![root];
    for _ in 1..MAX_DEPTH {
        // Cấp trên rỗng vẫn hỏi (bằng id rỗng, không chuyên mục nào có cha như vậy) để giữ số truy vấn.
        let mut parents: Vec<Option<Uuid>> = level.iter().copied().map(Some).collect();
        if parents.is_empty() {
            parents.push(Some(Uuid::nil()));
        }
        let children = read
            .find::<Term>()
            .filter(Term::PARENT_ID.is_in(parents))
            .select((Term::ID,))
            .all()
            .await?;
        // `seen`: dữ liệu hỏng thành vòng thì không lặp lại. Sắp theo id để phần bị cắt (nếu có) là cố định.
        level = children.into_iter().map(|(id,)| id).filter(|id| seen.insert(*id)).collect();
        level.sort_unstable();
        let room = SUBTREE_MAX.saturating_sub(found.len());
        if level.len() > room {
            tracing::warn!(limit = SUBTREE_MAX, term_id = %root, "category tree too large; some are left out");
            level.truncate(room);
        }
        found.extend_from_slice(&level);
    }
    Ok(found)
}

/// Những term trong `ids` đang có trang, theo từng ngôn ngữ của `locales`: cây con của nó có ít nhất một bài viết đang đăng ở ngôn ngữ đó (cùng
/// luật với trang chuyên mục, `public::live_term`). Số truy vấn chỉ phụ thuộc độ sâu của cây và số ngôn ngữ, không theo số term.
pub(crate) async fn shown_in<D: Queries + Sync>(
    read: &D,
    ids: &[Uuid],
    locales: &BTreeSet<String>,
) -> Result<HashSet<(Uuid, String)>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut seen: HashSet<Uuid> = ids.iter().copied().collect();
    let mut parents: HashMap<Uuid, Uuid> = HashMap::new();
    let mut level: Vec<Uuid> = seen.iter().copied().collect();
    for _ in 1..MAX_DEPTH {
        if level.is_empty() {
            break;
        }
        let children = read.find::<Term>().filter(Term::PARENT_ID.is_in(level.drain(..).map(Some)));
        let children = children.order_asc(Term::ID).limit(SUBTREE_MAX as u64 + 1);
        for (id, parent) in children.select((Term::ID, Term::PARENT_ID)).all().await? {
            let Some(parent) = parent else { continue };
            // Quá trần thì bỏ phần còn lại: term mất phần đó chỉ có thể bị coi là chưa hiện.
            if seen.len() < SUBTREE_MAX + ids.len() || seen.contains(&id) {
                parents.insert(id, parent);
                if seen.insert(id) {
                    level.push(id);
                }
            }
        }
    }
    let mut shown = HashSet::new();
    for locale in locales {
        let live = read.find::<Term>().filter(Term::ID.is_in(seen.iter().copied()));
        let live = live.filter(carries_live_post(read, std::slice::from_ref(locale), None));
        for (id,) in live.select((Term::ID,)).all().await? {
            // Có bài thì mọi chuyên mục trên nó cũng có trang. Trần số bước: dữ liệu hỏng thành vòng cũng dừng.
            let mut at = Some(id);
            for _ in 0..MAX_DEPTH {
                let Some(id) = at else { break };
                shown.insert((id, locale.clone()));
                at = parents.get(&id).copied();
            }
        }
    }
    Ok(shown)
}

/// Term có ít nhất một bài viết đang đăng ở `locales`, thuộc `units`, gắn TRỰC TIẾP vào nó.
pub(crate) fn carries_live_post<D: Queries>(
    read: &D,
    locales: &[String],
    units: Option<&[Uuid]>,
) -> Cond<Term>
where
    Tenant: AcceptedBy<D::Access>,
{
    Term::ID.exists_in(
        read.sub(EntryTerm::ID).filter(
            EntryTerm::ENTRY_ID
                .exists_in(live_posts(read, locales, units), PublishedListing::ENTRY_ID),
        ),
        EntryTerm::TERM_ID,
    )
}

/// Câu con: bài viết đang đăng ở `locales` của các nút `units`, không bị ẩn vì lý do pháp lý.
pub(crate) fn live_posts<D: Queries>(
    read: &D,
    locales: &[String],
    units: Option<&[Uuid]>,
) -> Sub<PublishedListing, Uuid>
where
    Tenant: AcceptedBy<D::Access>,
{
    let sub = read
        .sub(PublishedListing::ENTRY_ID)
        .filter(PublishedListing::LOCALE.is_in(locales.to_vec()))
        .filter(PublishedListing::KIND.eq(EntryKind::Post.as_str().to_owned()))
        .filter(shown());
    match units {
        Some(units) => sub.filter(PublishedListing::ORG_ID.is_in(units.to_vec())),
        None => sub,
    }
}
