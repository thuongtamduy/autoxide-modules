//! Gộp và tách khách: phần mà khai từng bảng (`relocation.rs`) không nói được, vì phải nhìn vào dòng của cả hai khách.
//!
//! Tách thì chuyên mục, tác giả ở nút trên được CHÉP với ID cũ, nên sau đó hai khách cùng giữ "một" chuyên mục. Lúc gộp, core bỏ qua dòng
//! trùng khoá; ở đây là những gì đi quanh dòng đó:
//!
//! - **Hồ sơ tác giả khách nhận đã xoá theo yêu cầu** (`authors_erased.rs`): không sang, kể cả tên trên bài.
//! - **Chuyên mục hai bên cùng có: của khách nhận, trọn vẹn.** Bản dịch, SEO, địa chỉ cũ mà chỉ khách bị gộp thêm vào bản chép của nó thì ở lại:
//!   chèn vào là chuyên mục chung của khách nhận tự dưng có `noindex` hay canonical của website khác.
//! - **Chuyên mục, tác giả hai bên cùng có mà ở khách nhận lại thuộc một nút bên cạnh** (hai nhánh cùng gốc lần lượt gộp vào một khách thứ ba):
//!   đưa lên nút chung gần nhất, không thì bài vừa sang mất chuyên mục.
//! - **Cây chuyên mục quá sâu** sau khi ghép hai cây: từ chối, nêu chuyên mục phải dời.
//! - Tách: dòng nối tới chuyên mục, tác giả không sang (nút từng dời chỗ trong cây tổ chức) thì bỏ; địa chỉ cũ của chuyên mục được chép thì chép
//!   theo; tin báo đang chờ ở khách cũ thì xếp lại ở khách mới (`notice::after_split`).
//!
//! `RelocationCheck` còn ở hạng thử nghiệm của core (`docs/CORE-REQUESTS.md`): không có cách ổn định nào để một dòng ở lại khi gộp.

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantLatest, TenantTx, count};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{JobContext, JobHandler};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_kernel::unstable::tenancy::{
    Narrowed, RelocationCheck, RelocationContext, RelocationKind, RelocationWarning,
};
use uuid::Uuid;

use crate::authors::{Author, EntryAuthor};
use crate::authors_erased::ErasedAuthor;
use crate::entity::EntryListing;
use crate::notice;
use crate::redirects::{AUTO, Redirect};
use crate::relocation_images::{self, SettleMerged};
use crate::split_mark;
use crate::terms;
use crate::terms_model::{EntryTerm, MAX_DEPTH, Term, TermText};
use crate::terms_seo::TermSeoRow;

/// Số ID tối đa mỗi câu ghi: dưới trần tham số của cả hai database.
const BATCH: usize = 1000;

pub(crate) struct SharedRows;

/// Một chuyên mục / thẻ, phần cần để đặt nó vào cây.
#[derive(Clone, Copy)]
struct Place {
    org: Uuid,
    parent: Option<Uuid>,
}

type Places = HashMap<Uuid, Place>;

async fn places(read: &TenantLatest<'_>) -> Result<Places, Error> {
    let rows = read.find::<Term>().select((Term::ID, Term::ORG_ID, Term::PARENT_ID)).all().await?;
    Ok(rows.into_iter().map(|(id, org, parent)| (id, Place { org, parent })).collect())
}

async fn authors(read: &TenantLatest<'_>) -> Result<HashMap<Uuid, Uuid>, Error> {
    let rows = read.find::<Author>().select((Author::ID, Author::ORG_ID)).all().await?;
    Ok(rows.into_iter().collect())
}

/// Chuyên mục, tác giả của hai khách trước lượt gộp.
struct Both {
    coming: Places,
    here: Places,
    authors_coming: HashMap<Uuid, Uuid>,
    authors_here: HashMap<Uuid, Uuid>,
}

impl Both {
    /// `None`: khách nhận chưa từng có module này, không có gì để trùng.
    async fn read(context: &RelocationContext) -> Result<Option<Both>, Error> {
        if !context.target_has_module("content").await? {
            return Ok(None);
        }
        let (source, target) = (context.source_latest(), context.target_latest());
        Ok(Some(Both {
            coming: places(&source).await?,
            here: places(&target).await?,
            authors_coming: authors(&source).await?,
            authors_here: authors(&target).await?,
        }))
    }

    /// Chuyên mục, thẻ hai bên cùng có.
    fn shared(&self) -> Vec<Uuid> {
        sorted(self.coming.keys().filter(|id| self.here.contains_key(id)).copied())
    }

    /// Hồ sơ tác giả hai bên cùng có.
    fn shared_authors(&self) -> Vec<Uuid> {
        let coming = self.authors_coming.keys();
        sorted(coming.filter(|id| self.authors_here.contains_key(id)).copied())
    }

    /// Hồ sơ đang tới mà khách nhận đã xoá theo yêu cầu. Khách nhận đang có lại hồ sơ đó thì không tính: chính nó đã nhận.
    async fn refused(&self, context: &RelocationContext) -> Result<Vec<Uuid>, Error> {
        let target = context.target_latest();
        let erased = target.find::<ErasedAuthor>().select((ErasedAuthor::ID,)).all().await?;
        Ok(sorted(erased.into_iter().map(|(id,)| id).filter(|id| {
            self.authors_coming.contains_key(id) && !self.authors_here.contains_key(id)
        })))
    }
}

/// Ảnh của các hồ sơ `authors` ở khách bị gộp.
async fn photos(
    context: &RelocationContext,
    authors: &[Uuid],
) -> Result<Vec<(Uuid, Option<Uuid>)>, Error> {
    let source = context.source_latest();
    let find = source.find::<Author>().filter(Author::ID.is_in(authors.iter().copied()));
    find.select((Author::ID, Author::PHOTO_FILE_ID)).all().await
}

/// Thứ tự cố định: kế hoạch và lúc chép phải trả lời như nhau.
fn sorted(ids: impl Iterator<Item = Uuid>) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = ids.collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Chuyên mục đang tới nằm sâu quá trần sau khi ghép vào cây của khách nhận; mỗi chuỗi nêu một chuyên mục, là chuyên mục cấp dưới trần đầu
/// tiên.
fn too_deep(both: &Both) -> Vec<Uuid> {
    // Độ sâu của `id` sau khi gộp. Chuyên mục hai bên cùng có thì theo cây của khách nhận. Cây hỏng thành vòng thì dừng ở trần.
    let depth = |id: Uuid| {
        let (mut at, mut depth) = (Some(id), 0);
        while let Some(id) = at.filter(|_| depth <= MAX_DEPTH + 1) {
            let Some(place) = both.here.get(&id).or_else(|| both.coming.get(&id)) else { break };
            depth += 1;
            at = place.parent;
        }
        depth
    };
    let coming = both.coming.keys().filter(|id| !both.here.contains_key(id)).copied();
    sorted(coming.filter(|id| depth(*id) == MAX_DEPTH + 1))
}

/// Việc đưa chuyên mục, tác giả của khách nhận lên nút mà nhánh vừa gộp thấy được: ID → nút mới.
#[derive(Default)]
struct Lifts {
    terms: Vec<(Uuid, Uuid)>,
    authors: Vec<(Uuid, Uuid)>,
}

/// Dòng dùng chung mà bài hay chuyên mục đang tới cần, nhưng ở khách nhận lại thuộc nút không nằm trên nơi nhánh sẽ đứng.
async fn lifts(context: &RelocationContext, both: &Both, refused: &[Uuid]) -> Result<Lifts, Error> {
    let source = context.source_latest();
    let used =
        source.find::<EntryTerm>().select((EntryTerm::TERM_ID,)).group_by(EntryTerm::TERM_ID);
    let used = used.all().await?.into_iter().map(|(id,)| id);
    // Cha của chuyên mục đang tới cũng phải thấy được: con thừa kế cây của cha.
    let coming = both.coming.iter().filter(|(id, _)| !both.here.contains_key(id));
    let parents = coming.filter_map(|(_, place)| place.parent);
    let wanted = sorted(used.chain(parents).filter(|id| both.here.contains_key(id)));
    let writers = source
        .find::<EntryAuthor>()
        .select((EntryAuthor::AUTHOR_ID,))
        .group_by(EntryAuthor::AUTHOR_ID);
    let writers = writers.all().await?.into_iter().map(|(id,)| id);
    let writers =
        sorted(writers.filter(|id| both.authors_here.contains_key(id) && !refused.contains(id)));
    if wanted.is_empty() && writers.is_empty() {
        return Ok(Lifts::default());
    }

    let target = context.target_latest();
    let tenant = context.target_tenant();
    // Từ nơi nhánh sẽ đứng lên gốc: mỗi nút ở đây đều thấy được từ nhánh.
    let mut above: Vec<Uuid> = OrgTree::ancestors(&target, tenant, context.org())
        .await?
        .into_iter()
        .map(|unit| unit.as_uuid())
        .collect();
    let root = root_of(tenant).as_uuid();
    if !above.contains(&root) {
        above.push(root);
    }
    let homes =
        both.here.values().map(|place| place.org).chain(both.authors_here.values().copied());
    let homes: Vec<OrgId> = sorted(homes).into_iter().map(OrgId::from_uuid).collect();
    let over: HashSet<(Uuid, Uuid)> = OrgTree::ancestors_of(&target, tenant, &homes)
        .await?
        .into_iter()
        .map(|(unit, over)| (unit.as_uuid(), over.as_uuid()))
        .collect();
    // Nút chung gần nhất của `org` và nơi nhánh đứng, không thấp hơn bậc `from` của `above`.
    let meet = |org: Uuid, from: usize| {
        let mut steps = above.iter().enumerate().skip(from);
        steps
            .find(|(_, unit)| **unit == org || over.contains(&(org, **unit)))
            .map_or(above.len() - 1, |(step, _)| step)
    };
    let mut step_of: HashMap<Uuid, usize> = HashMap::new();
    let mut waiting: Vec<(Uuid, usize)> = wanted.into_iter().map(|id| (id, 0)).collect();
    while let Some((id, from)) = waiting.pop() {
        let Some(place) = both.here.get(&id) else { continue };
        let step = meet(place.org, from);
        if step_of.get(&id).is_some_and(|known| *known >= step) {
            continue;
        }
        step_of.insert(id, step);
        // Cha không được ở dưới con: đưa con lên thì đưa cả các chuyên mục trên nó.
        waiting.extend(place.parent.map(|parent| (parent, step)));
    }
    let moved =
        |id: Uuid, org: Uuid, step: usize| (above[step] != org).then_some((id, above[step]));
    let mut terms: Vec<(Uuid, Uuid)> = step_of
        .into_iter()
        .filter_map(|(id, step)| moved(id, both.here.get(&id)?.org, step))
        .collect();
    terms.sort_unstable();
    let authors = writers
        .into_iter()
        .filter_map(|id| both.authors_here.get(&id).and_then(|org| moved(id, *org, meet(*org, 0))))
        .collect();
    Ok(Lifts { terms, authors })
}

/// Chuyển hướng tự động của chuyên mục, thẻ.
async fn term_redirects(read: &TenantLatest<'_>) -> Result<Vec<Redirect>, Error> {
    let find = read.find::<Redirect>().filter(Redirect::TERM_ID.is_not_null());
    find.filter(Redirect::SOURCE.eq(AUTO.to_owned())).order_asc(Redirect::ID).all().await
}

/// Địa chỉ cũ của chuyên mục / thẻ ở khách bị gộp mà không sang.
struct OldAddresses {
    stay: Vec<Uuid>,
    /// Trong đó, số địa chỉ của chuyên mục SANG được: khách nhận từng dùng đúng địa chỉ ấy cho một chuyên mục khác, và mỗi địa chỉ chỉ dẫn tới một nơi.
    taken: usize,
}

async fn old_addresses(context: &RelocationContext, both: &Both) -> Result<OldAddresses, Error> {
    let used: HashSet<(String, String, String)> = term_redirects(&context.target_latest())
        .await?
        .into_iter()
        .map(|row| (row.locale, row.scope, row.from_path))
        .collect();
    let mut all = OldAddresses { stay: Vec::new(), taken: 0 };
    for row in term_redirects(&context.source_latest()).await? {
        // Chuyên mục hai bên cùng có thì địa chỉ cũ là của khách nhận, trọn vẹn.
        let shared = row.term_id.is_some_and(|term| both.here.contains_key(&term));
        let taken = !shared && used.contains(&(row.locale, row.scope, row.from_path));
        if shared || taken {
            all.stay.push(row.id);
        }
        all.taken += usize::from(taken);
    }
    all.stay.sort_unstable();
    Ok(all)
}

#[autoxide_kernel::async_trait]
impl RelocationCheck for SharedRows {
    // Hai việc của lượt tách được kernel hỏi dù trả gì ở đây; không bắt bước đóng băng của lượt tách đọc thêm.
    fn applies(&self, kind: RelocationKind) -> bool {
        kind == RelocationKind::Merge
    }

    async fn refusals(&self, context: &RelocationContext) -> Result<Vec<Error>, Error> {
        if context.kind() != RelocationKind::Merge {
            return Ok(Vec::new());
        }
        let Some(both) = Both::read(context).await? else { return Ok(Vec::new()) };
        let deep = too_deep(&both);
        Ok(deep.first().map(|first| merge_too_deep(*first, deep.len())).into_iter().collect())
    }

    async fn narrow(&self, context: &RelocationContext) -> Result<Narrowed, Error> {
        let mut narrowed = Narrowed::new();
        if context.kind() != RelocationKind::Merge {
            return Ok(narrowed);
        }
        let Some(both) = Both::read(context).await? else { return Ok(narrowed) };
        let refused = both.refused(context).await?;
        if !refused.is_empty() {
            narrowed = narrowed.warn(
                "content_author",
                "content.merge_erased_authors_left_out",
                format!(
                    "{} author profile(s) do not come, because the receiving tenant erased them on request: the posts \
                     of the merged tenant that name them come without that author.",
                    refused.len()
                ),
            );
        }
        let source = context.source_latest();
        // Khách bị gộp đã xoá theo yêu cầu, khách nhận còn bản của mình: không tự xoá (bài của khách nhận đang dùng), chỉ nói.
        let erased = source.find::<ErasedAuthor>().select((ErasedAuthor::ID,)).all().await?;
        let kept = erased.iter().filter(|(id,)| both.authors_here.contains_key(id)).count();
        if kept > 0 {
            narrowed = narrowed.warn(
                "content_author",
                "content.merge_erased_authors_kept",
                format!(
                    "The merged tenant erased {kept} author profile(s) on request that the receiving tenant still \
                     holds. They stay: erase them there too if the request was meant for both."
                ),
            );
        }
        let shared = both.shared();
        let own = own_words(&source, &context.target_latest(), &shared).await?;
        if own > 0 {
            narrowed = narrowed.warn(
                "content_term",
                "content.merge_shared_terms_kept",
                format!(
                    "{own} category or tag row(s) (a translation or the search engine settings in one language) of \
                     categories both tenants have were added or changed at the merged tenant. They do not come: the \
                     receiving tenant's names, addresses and settings stay. Add at the receiving tenant what is still needed."
                ),
            );
        }
        let lifts = lifts(context, &both, &refused).await?;
        if !lifts.terms.is_empty() || !lifts.authors.is_empty() {
            narrowed = narrowed.warn(
                "content_term",
                "content.merge_shared_rows_lifted",
                format!(
                    "{} categories or tags and {} author profiles that both tenants have belong to a unit of the \
                     receiving tenant beside the one the merged tenant joins. They move up to the nearest unit above \
                     both, so that the posts of both keep them; from then on only people of that unit may change them.",
                    lifts.terms.len(),
                    lifts.authors.len()
                ),
            );
        }
        let old = old_addresses(context, &both).await?;
        if old.taken > 0 {
            narrowed = narrowed.warn(
                "content_redirect",
                "content.merge_old_addresses_dropped",
                format!(
                    "{} former address(es) of categories or tags do not come: a category of the receiving tenant once \
                     had the same address, and an address leads to one place only. Readers who kept those links reach \
                     the category of the receiving tenant, or nothing on a website that does not show it.",
                    old.taken
                ),
            );
        }
        Ok(narrowed
            .leave_out("content_author", "id", refused.iter().copied())
            .leave_out("content_entry_author", "author_id", refused)
            .leave_out("content_term_text", "term_id", shared.iter().copied())
            .leave_out("content_term_seo", "term_id", shared)
            .leave_out("content_redirect", "id", old.stay))
    }

    /// Trong transaction chép. Core đóng băng cả hai khách trong lượt gộp, nên thứ đọc ở đây là thứ kế hoạch đã đọc.
    async fn complete_merge(
        &self,
        context: &RelocationContext,
        receiving: &TenantTx,
    ) -> Result<(), Error> {
        let Some(both) = Both::read(context).await? else { return Ok(()) };
        let refused = both.refused(context).await?;
        let lifts = lifts(context, &both, &refused).await?;
        let now = Timestamp::now();
        // Không ghi event cho từng dòng: nơi giữ bản sao đã phải đọc lại cả khách theo `kernel.relocation_finished`.
        for (unit, ids) in by_unit(lifts.terms) {
            for ids in ids.chunks(BATCH) {
                receiving
                    .update::<Term>()
                    .set(Term::ORG_ID, unit)
                    .set(Term::UPDATED_AT, now)
                    .filter(Term::ID.is_in(ids.iter().copied()))
                    .exec()
                    .await?;
                // Địa chỉ cũ của chuyên mục mang nút của nó: website của nhánh vừa sang cũng phải theo được.
                receiving
                    .update::<Redirect>()
                    .set(Redirect::ORG_ID, unit)
                    .set(Redirect::UPDATED_AT, now)
                    .filter(Redirect::TERM_ID.is_in(ids.iter().copied().map(Some)))
                    .filter(Redirect::SOURCE.eq(AUTO.to_owned()))
                    .exec()
                    .await?;
            }
        }
        for (unit, ids) in by_unit(lifts.authors) {
            for ids in ids.chunks(BATCH) {
                receiving
                    .update::<Author>()
                    .set(Author::ORG_ID, unit)
                    .set(Author::UPDATED_AT, now)
                    .filter(Author::ID.is_in(ids.iter().copied()))
                    .exec()
                    .await?;
            }
        }
        // Liên kết file tới theo ID của bản ghi, kể cả ảnh của hồ sơ và SEO vừa bị bỏ lại.
        match context.receiving_tenant() {
            Some(tenant) => {
                let images = SettleMerged {
                    erased: photos(context, &refused).await?,
                    authors: both.shared_authors(),
                    terms: both.shared(),
                };
                relocation_images::queue(receiving, tenant, images).await
            }
            None => Ok(()),
        }
    }

    async fn split_warnings(
        &self,
        context: &RelocationContext,
    ) -> Result<Vec<RelocationWarning>, Error> {
        let source = context.source_latest();
        // Đếm theo từng chuyên mục, tác giả: khách có thể có hàng triệu dòng nối.
        let top = [context.org()];
        let branch = OrgTree::descendants(&source, context.source_tenant(), &top).await?;
        let branch: Vec<Uuid> = branch.into_iter().map(|unit| unit.as_uuid()).collect();
        let posts = || {
            let posts = source.sub(EntryListing::ID);
            posts.filter(EntryListing::ORG_ID.is_in(branch.iter().copied()))
        };
        let left = |ties: Vec<(Uuid, i64)>| -> i64 {
            ties.iter().filter(|(to, _)| !context.moved(*to)).map(|(_, ties)| ties).sum()
        };
        let ties = source.find::<EntryTerm>().filter(EntryTerm::ENTRY_ID.in_sub(posts()));
        let ties = ties.select((EntryTerm::TERM_ID, count())).group_by(EntryTerm::TERM_ID);
        let terms = left(ties.all().await?);
        let ties = source.find::<EntryAuthor>().filter(EntryAuthor::ENTRY_ID.in_sub(posts()));
        let ties = ties.select((EntryAuthor::AUTHOR_ID, count())).group_by(EntryAuthor::AUTHOR_ID);
        let authors = left(ties.all().await?);
        if terms + authors == 0 {
            return Ok(Vec::new());
        }
        Ok(vec![RelocationWarning::new(
            "content_entry_term",
            "content.split_links_left",
            format!(
                "Posts of the branch are tied {terms} time(s) to a category or tag and {authors} time(s) to an author \
                 of a unit that is not above theirs (a unit was moved in the organization tree). Those do not go and \
                 their posts already do not show them; the ties are dropped at the new tenant."
            ),
        )])
    }

    async fn complete_split(
        &self,
        context: &RelocationContext,
        created: &TenantTx,
    ) -> Result<(), Error> {
        split_mark::put(created, context.target_tenant()).await?;
        copy_old_addresses(context, created).await
    }
}

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

/// Nghe [`FINISHED`]: việc dọn mà lượt tách không cho làm trong transaction chép (core đếm lại từng dòng đã sang). Giao lại event không đổi gì.
pub(crate) struct AfterSplit;

#[autoxide_kernel::async_trait]
impl EventHandler for AfterSplit {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        if event.payload.get("kind").and_then(|kind| kind.as_str()) != Some("split") {
            return Ok(());
        }
        tidy(&event.tenant).await
    }
}

/// Loại job làm bù (`Manifest::after_missed_events`): khách mới mà gói chưa có module này thì không nhận được [`FINISHED`]; bật lại thì
/// core xếp job này. Khách chưa từng tách mà tắt rồi bật lại module cũng chạy nó: không có dòng treo, không có dấu vừa tách, nên không đổi gì.
pub(crate) const CATCH_UP: &str = "content.tidy_after_split";

#[autoxide_kernel::async_trait]
impl JobHandler for AfterSplit {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        tidy(tenant).await
    }
}

async fn tidy(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    terms::lock_tree(&transaction, tenant).await?;
    drop_dangling(&transaction).await?;
    if let Some(split_at) = split_mark::take(&transaction).await? {
        notice::after_split(&transaction, tenant, split_at).await?;
    }
    transaction.commit().await
}

/// Khách mới: bỏ dòng nối tới chuyên mục, tác giả không sang, và chuyên mục mất cha thì lên cấp một. Bài ở đó vốn không hiện chúng: nút của
/// chuyên mục không nằm trên nút của bài.
async fn drop_dangling(created: &TenantTx) -> Result<(), Error> {
    let terms = created.sub(Term::ID);
    let kept = EntryTerm::TERM_ID.exists_in(terms, Term::ID);
    created.delete::<EntryTerm>().filter(!kept).exec().await?;
    let authors = created.sub(Author::ID);
    let kept = EntryAuthor::AUTHOR_ID.exists_in(authors, Author::ID);
    created.delete::<EntryAuthor>().filter(!kept).exec().await?;
    let rows = created.find::<Term>().select((Term::ID, Term::PARENT_ID)).all().await?;
    let known: HashSet<Uuid> = rows.iter().map(|(id, _)| *id).collect();
    let orphans: Vec<Uuid> = rows
        .iter()
        .filter(|(_, parent)| parent.is_some_and(|parent| !known.contains(&parent)))
        .map(|(id, _)| *id)
        .collect();
    for ids in orphans.chunks(BATCH) {
        created
            .update::<Term>()
            .set(Term::PARENT_ID, None)
            .set(Term::UPDATED_AT, Timestamp::now())
            .filter(Term::ID.is_in(ids.iter().copied()))
            .exec()
            .await?;
    }
    Ok(())
}

/// Địa chỉ cũ của chuyên mục / thẻ được chép từ nút trên: chuyển hướng tự động đi theo NÚT nên ở lại với nút trên. ID mới, vì khách cũ còn giữ
/// dòng gốc trong cùng database; gộp về thì dòng của khách nhận thắng ([`old_addresses`]).
async fn copy_old_addresses(context: &RelocationContext, created: &TenantTx) -> Result<(), Error> {
    let terms = created.find::<Term>().select((Term::ID,)).all().await?;
    let terms: HashSet<Uuid> = terms.into_iter().map(|(id,)| id).collect();
    let target: TenantId = context.target_tenant();
    let left = term_redirects(&context.source_latest()).await?.into_iter().filter(|row| {
        !context.moved(row.id) && row.term_id.is_some_and(|term| terms.contains(&term))
    });
    let copies: Vec<Redirect> = left
        .map(|row| Redirect {
            id: Uuid::now_v7(),
            tenant_id: TenantKey::new(target),
            org_id: root_of(target).as_uuid(),
            ..row
        })
        .collect();
    let source = [
        Redirect::TENANT_ID.key(),
        Redirect::LOCALE.key(),
        Redirect::SCOPE.key(),
        Redirect::FROM_PATH.key(),
    ];
    created.insert_many(copies).on_conflict_do_nothing(source).exec().await?;
    Ok(())
}

/// Số dòng chữ, SEO của các chuyên mục dùng chung `shared` mà ở khách bị gộp khác với khách nhận (thêm ngôn ngữ, đổi tên, đặt SEO).
async fn own_words(
    source: &TenantLatest<'_>,
    target: &TenantLatest<'_>,
    shared: &[Uuid],
) -> Result<usize, Error> {
    type Texts = HashMap<(Uuid, String), [String; 3]>;
    type Seos = HashMap<(Uuid, String), ([String; 3], bool, Option<Uuid>)>;
    let texts = |rows: Vec<TermText>| -> Texts {
        let key =
            |row: TermText| ((row.term_id, row.locale), [row.name, row.slug, row.description]);
        rows.into_iter().map(key).collect()
    };
    let seos = |rows: Vec<TermSeoRow>| -> Seos {
        let key = |row: TermSeoRow| {
            let words = [row.meta_title, row.meta_description, row.canonical_url];
            ((row.term_id, row.locale), (words, row.noindex, row.og_file_id))
        };
        rows.into_iter().map(key).collect()
    };
    let mut own = 0;
    for ids in shared.chunks(BATCH) {
        let of = || TermText::TERM_ID.is_in(ids.iter().copied());
        let theirs = texts(source.find::<TermText>().filter(of()).all().await?);
        let ours = texts(target.find::<TermText>().filter(of()).all().await?);
        own += theirs.iter().filter(|(key, value)| ours.get(key) != Some(value)).count();
        let of = || TermSeoRow::TERM_ID.is_in(ids.iter().copied());
        let theirs = seos(source.find::<TermSeoRow>().filter(of()).all().await?);
        let ours = seos(target.find::<TermSeoRow>().filter(of()).all().await?);
        own += theirs.iter().filter(|(key, value)| ours.get(key) != Some(value)).count();
    }
    Ok(own)
}

fn by_unit(moves: Vec<(Uuid, Uuid)>) -> HashMap<Uuid, Vec<Uuid>> {
    let mut units: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (id, unit) in moves {
        units.entry(unit).or_default().push(id);
    }
    units
}

fn merge_too_deep(term: Uuid, count: usize) -> Error {
    Error::conflict(
        "content.merge_terms_too_deep",
        "Merging would put {count} categories below level {max_depth}, the deepest allowed; the first is {term_id}. Move them higher in one of the two tenants, then merge.",
    )
    .with_param("count", count)
    .with_param("max_depth", MAX_DEPTH)
    .with_param("term_id", term)
}
