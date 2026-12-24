//! Phần đọc kèm của endpoint công khai, nạp THEO LÔ cho cả trang bài: chuyên mục / thẻ (tên ở ngôn ngữ của trang),
//! tác giả, ảnh đại diện, SEO bản đã đăng, bản dịch đã đăng. Mỗi hàm một hay hai truy vấn bất kể trang có bao nhiêu
//! bài (không N+1). Chỉ đọc dữ liệu công khai: SEO bản `published`, bản dịch có bản đã đăng.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantRead};
use autoxide_kernel::error::Error;
use uuid::Uuid;

use crate::addresses::{Address, Place, scope_of};
use crate::authors::{Author, EntryAuthor};
use crate::public::PublishedListing;
use crate::restrictions::shown;
use crate::seo::{STAGE_PUBLISHED, SeoRow};
use crate::sites::{self, Site};
use crate::terms_model::{EntryTerm, Term, TermKind, TermText};
use crate::translations::EntryGroup;

/// Một chuyên mục / thẻ gắn vào bài, với tên ở ngôn ngữ của bài.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TermRef {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub place: Place,
}

/// Chuyên mục và thẻ của một bài, theo thứ tự gắn (chuyên mục đầu là chuyên mục chính).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EntryTerms {
    pub categories: Vec<TermRef>,
    pub tags: Vec<TermRef>,
}

/// Phần kèm của nhiều bài, theo id bài.
#[derive(Debug, Default)]
pub(crate) struct Decorations {
    pub terms: HashMap<Uuid, EntryTerms>,
    /// Tác giả theo thứ tự hiển thị.
    pub authors: HashMap<Uuid, Vec<Author>>,
}

/// Chuyên mục / thẻ và tác giả của các bài `ids` (một trang: tối đa vài chục id, dưới giới hạn tham số). Bốn truy vấn
/// (không bài nào thì không truy vấn): liên kết term, tên term ở `locale`, liên kết tác giả, hồ sơ tác giả. Term
/// không có tên ở `locale` bị bỏ — không rơi về ngôn ngữ khác.
///
/// Có website (`site`): chỉ term / tác giả của nút website và các nút trên (luật gắn đã giữ điều này; lọc lại để dữ
/// liệu cũ hay cây tổ chức vừa đổi không lộ dòng của nhánh khác), cùng số truy vấn.
pub(crate) async fn decorations(
    read: &TenantRead<'_>,
    site: Option<&Site>,
    address: &Address,
    ids: &[Uuid],
    locale: &str,
) -> Result<Decorations, Error> {
    if ids.is_empty() {
        return Ok(Decorations::default());
    }
    Ok(Decorations {
        terms: terms_of(read, site, address, ids, locale).await?,
        authors: authors_of(read, site, ids).await?,
    })
}

async fn terms_of(
    read: &TenantRead<'_>,
    site: Option<&Site>,
    address: &Address,
    ids: &[Uuid],
    locale: &str,
) -> Result<HashMap<Uuid, EntryTerms>, Error> {
    let mut links =
        read.find::<EntryTerm>().filter(EntryTerm::ENTRY_ID.is_in(ids.to_vec())).all().await?;
    if links.is_empty() {
        return Ok(HashMap::new());
    }
    // Sắp trong bộ nhớ: mỗi bài vài term, gọn hơn thêm cột sắp cho index.
    links.sort_by_key(|link| (link.entry_id, link.sort_order));
    let term_ids: HashSet<Uuid> = links.iter().map(|link| link.term_id).collect();
    let mut find = read
        .find::<TermText>()
        .filter(TermText::TERM_ID.is_in(term_ids))
        .filter(TermText::LOCALE.eq(locale.to_owned()));
    if let Some(chain) = sites::chain(site) {
        find = find
            .filter(TermText::TERM_ID.in_sub(read.sub(Term::ID).filter(Term::ORG_ID.is_in(chain))));
    }
    let texts: HashMap<Uuid, TermText> =
        find.all().await?.into_iter().map(|text| (text.term_id, text)).collect();
    let mut terms: HashMap<Uuid, EntryTerms> = HashMap::new();
    for link in links {
        let Some(text) = texts.get(&link.term_id) else {
            continue;
        };
        let term = TermRef {
            id: text.term_id,
            name: text.name.clone(),
            slug: text.slug.clone(),
            place: address.place(locale, scope_of(&text.kind), &format!("/{}", text.slug)),
        };
        let entry = terms.entry(link.entry_id).or_default();
        if text.kind == TermKind::Category.as_str() {
            entry.categories.push(term);
        } else {
            entry.tags.push(term);
        }
    }
    Ok(terms)
}

async fn authors_of(
    read: &TenantRead<'_>,
    site: Option<&Site>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Author>>, Error> {
    let mut links =
        read.find::<EntryAuthor>().filter(EntryAuthor::ENTRY_ID.is_in(ids.to_vec())).all().await?;
    if links.is_empty() {
        return Ok(HashMap::new());
    }
    links.sort_by_key(|link| (link.entry_id, link.position));
    let author_ids: HashSet<Uuid> = links.iter().map(|link| link.author_id).collect();
    let profiles: HashMap<Uuid, Author> = read
        .find::<Author>()
        .filter(Author::ID.is_in(author_ids))
        .all()
        .await?
        .into_iter()
        .filter(|author| sites::visible(site, author.org_id))
        .map(|author| (author.id, author))
        .collect();
    let mut authors: HashMap<Uuid, Vec<Author>> = HashMap::new();
    for link in links {
        if let Some(author) = profiles.get(&link.author_id) {
            authors.entry(link.entry_id).or_default().push(author.clone());
        }
    }
    Ok(authors)
}

/// SEO bản đã đăng của một mục; `None` khi chưa đặt.
pub(crate) async fn published_seo(
    read: &TenantRead<'_>,
    entry_id: Uuid,
) -> Result<Option<SeoRow>, Error> {
    read.find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.eq(entry_id))
        .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
        .one()
        .await
}

/// Ảnh đại diện (bản đã đăng) của các mục `ids`, một truy vấn. Mục chưa đặt SEO: không có trong kết quả.
pub(crate) async fn featured_images(
    read: &TenantRead<'_>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Option<Uuid>>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = read
        .find::<SeoRow>()
        .filter(SeoRow::ENTRY_ID.is_in(ids.to_vec()))
        .filter(SeoRow::STAGE.eq(STAGE_PUBLISHED.to_owned()))
        .all()
        .await?;
    Ok(rows.into_iter().map(|row| (row.entry_id, row.featured_file_id)).collect())
}

/// Bản dịch ĐÃ ĐĂNG khác của mục `entry_id` (cùng nhóm, trừ chính nó), sắp theo ngôn ngữ. Nhóm nằm ở bản nháp (bản
/// dịch không có bản nháp riêng của nhóm), nên đọc nhóm từ `content_entry` rồi lấy bản đã đăng của các thành viên —
/// hai truy vấn; mỗi nhóm tối đa một mục mỗi ngôn ngữ nên kết quả nhỏ.
pub(crate) async fn translations(
    read: &TenantRead<'_>,
    entry_id: Uuid,
) -> Result<Vec<PublishedListing>, Error> {
    let Some(group) = read.find::<EntryGroup>().filter(EntryGroup::ID.eq(entry_id)).one().await?
    else {
        return Ok(Vec::new());
    };
    let members = read
        .sub(EntryGroup::ID)
        .filter(EntryGroup::TRANSLATION_GROUP_ID.eq(group.translation_group_id));
    read.find::<PublishedListing>()
        .filter(PublishedListing::ENTRY_ID.in_sub(members))
        .filter(PublishedListing::ENTRY_ID.ne(entry_id))
        .filter(shown())
        .order_asc(PublishedListing::LOCALE)
        .all()
        .await
}
