//! Dời một nút trong cây tổ chức: bài ở đó còn gắn chuyên mục, thẻ, tác giả của nút không còn nằm trên nó, nên website của nó thôi hiện chúng
//! (`public_load.rs`: website chỉ thừa kế từ nút của nó và các nút trên).
//!
//! Không tự sửa. Bỏ dòng nối thì dời nhầm rồi dời lại là mất hết; đưa chuyên mục lên nút chung thì người quản lý nhánh cũ mất quyền sửa chuyên
//! mục của họ. Dòng nối ở lại (dời lại chỗ cũ là hiện lại), và người đăng bài của các nút đó nhận MỘT tin, kèm danh sách bài phải xem
//! (`GET /entries?lost_links=true`). Tách một nhánh thành khách riêng thì dòng nối kiểu này bị bỏ (`relocation_check.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{AcceptedBy, Cond, Executor, Queries, Tenant, TenantTx};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::job::{Job, JobContext, JobHandler, JobQueue, JobRegistration};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;
use autoxide_notifications::api::Notifier;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::authors::{Author, EntryAuthor};
use crate::entity::EntryListing;
use crate::notice::{self, FAILURES, LINKS_LOST, Span};
use crate::terms_model::{EntryTerm, Term};

/// Event của module `organizations` (core).
pub(crate) const UNIT_MOVED: &str = "organizations.unit_moved";

/// Số nhóm nút ([`Group`]) tối đa một lượt lọc nêu trong câu truy vấn; sửa xong bài của các nhóm này thì các nhóm sau hiện ra.
const GROUPS_MAX: usize = 100;

/// Báo người đăng bài ở nút `unit` và các nút dưới nó. Chạy sau vài phút: dời nhầm rồi dời lại ngay thì không ai phải nhận tin.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellMoved {
    unit: Uuid,
}

impl Job for TellMoved {
    const KIND: &'static str = "content.tell_moved_unit";
}

/// Phần của payload `organizations.unit_moved` mà module cần.
#[derive(Debug, Deserialize)]
struct Moved {
    after: Placed,
}

#[derive(Debug, Deserialize)]
struct Placed {
    org_id: Uuid,
}

pub(crate) struct OnMoved;

#[autoxide_kernel::async_trait]
impl EventHandler for OnMoved {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Moved { after } =
            serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
        let unit = after.org_id;
        let transaction = event.tenant.db().begin_write().await?;
        queue(&transaction, &event.tenant, unit).await?;
        transaction.commit().await
    }
}

/// Xếp lượt báo cho nút `unit`, hết khoảng gộp này mới chạy.
pub(crate) async fn queue(
    transaction: &TenantTx,
    tenant: &TenantContext,
    unit: Uuid,
) -> Result<(), Error> {
    let options = Span::around(Timestamp::now(), FAILURES).options(&format!("moved:{unit}"));
    JobQueue::new("content").enqueue(transaction, tenant, &TellMoved { unit }, options).await?;
    Ok(())
}

struct ToMoved(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for ToMoved {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellMoved { unit } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let units = lost_below(&tenant.db().read_latest(), tenant, unit).await?;
        if units.is_empty() {
            return Ok(());
        }
        let page = format!("/content/entries?lost_links=true&org_id={unit}");
        notice::tell(notifier.as_ref(), tenant, job.id, &units, LINKS_LOST, &page).await
    }
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    notifier: Option<Arc<dyn Notifier>>,
) -> Result<(), Error> {
    // Module tổ chức của core có thể không có trong chương trình. Chạy cả khi gói của khách chỉ đọc: website đã đổi rồi.
    let moved = Subscription::optional(UNIT_MOVED, Arc::new(OnMoved));
    context.subscribe(moved.allowed_while_read_only())?;
    let tell = JobRegistration::new(TellMoved::KIND, Arc::new(ToMoved(notifier)));
    context.job(tell.allowed_while_read_only())
}

/// Các nút cùng thấy một bộ chuyên mục, thẻ và tác giả: bài ở đâu trong nhóm cũng hỏi bằng một điều kiện.
struct Group {
    units: Vec<Uuid>,
    /// Trong các nút có chuyên mục, thẻ: nút mà nhóm này thấy. `None`: thấy hết, không bài nào mất được.
    terms: Option<Vec<Uuid>>,
    /// Như `terms`, cho tác giả.
    authors: Option<Vec<Uuid>>,
}

/// Mục ở nhóm `group` gắn chuyên mục, thẻ hay tác giả của một nút mà nhóm không thấy. `EXISTS` tương quan hai tầng: đi từ từng mục theo unique
/// của bảng nối rồi khoá chính của chuyên mục, không dựng cả danh sách chuyên mục của khách.
fn carries_lost<D: Queries>(read: &D, group: &Group) -> Cond<EntryListing>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut either = Cond::any();
    if let Some(seen) = &group.terms {
        let hidden = read.sub(Term::ID).filter(!Term::ORG_ID.is_in(seen.iter().copied()));
        let links = read.sub(EntryTerm::ID).filter(EntryTerm::TERM_ID.exists_in(hidden, Term::ID));
        either = either.with(EntryListing::ID.exists_in(links, EntryTerm::ENTRY_ID));
    }
    if let Some(seen) = &group.authors {
        let hidden = read.sub(Author::ID).filter(!Author::ORG_ID.is_in(seen.iter().copied()));
        let links =
            read.sub(EntryAuthor::ID).filter(EntryAuthor::AUTHOR_ID.exists_in(hidden, Author::ID));
        either = either.with(EntryListing::ID.exists_in(links, EntryAuthor::ENTRY_ID));
    }
    EntryListing::ORG_ID.is_in(group.units.iter().copied()).with(either)
}

/// Các nhóm nút có bài, từ `top` xuống, mà bài ở đó CÓ THỂ mất thứ đang gắn. Khách chỉ đặt chuyên mục ở nút gốc thì không nhóm nào.
async fn groups<D: Queries + Executor>(
    read: &D,
    tenant: &TenantContext,
    top: Uuid,
) -> Result<Vec<Group>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let terms = read.find::<Term>().select((Term::ORG_ID,)).group_by(Term::ORG_ID).all().await?;
    let terms: BTreeSet<Uuid> = terms.into_iter().map(|(unit,)| unit).collect();
    let authors = read.find::<Author>().select((Author::ORG_ID,)).group_by(Author::ORG_ID);
    let authors: BTreeSet<Uuid> = authors.all().await?.into_iter().map(|(unit,)| unit).collect();
    let below = OrgTree::descendants(read, tenant.id(), &[OrgId::from_uuid(top)]).await?;
    let below: HashSet<Uuid> = below.into_iter().map(|unit| unit.as_uuid()).collect();
    let used = read.find::<EntryListing>().select((EntryListing::ORG_ID,));
    let used = used.group_by(EntryListing::ORG_ID).all().await?;
    let units: Vec<Uuid> =
        used.into_iter().map(|(unit,)| unit).filter(|unit| below.contains(unit)).collect();
    let ids: Vec<OrgId> = units.iter().copied().map(OrgId::from_uuid).collect();
    let mut chains: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (unit, over) in OrgTree::ancestors_of(read, tenant.id(), &ids).await? {
        chains.entry(unit.as_uuid()).or_default().push(over.as_uuid());
    }
    let root = root_of(tenant.id()).as_uuid();
    // Theo (chuyên mục thấy được, tác giả thấy được); có thứ tự để lần nào cũng như nhau.
    let mut groups: BTreeMap<[Vec<Uuid>; 2], Vec<Uuid>> = BTreeMap::new();
    for unit in units {
        let mut chain = chains.remove(&unit).unwrap_or_default();
        chain.extend([unit, root]);
        chain.sort_unstable();
        chain.dedup();
        let seen = |among: &BTreeSet<Uuid>| -> Vec<Uuid> {
            chain.iter().filter(|unit| among.contains(unit)).copied().collect()
        };
        groups.entry([seen(&terms), seen(&authors)]).or_default().push(unit);
    }
    let some = |seen: Vec<Uuid>, all: &BTreeSet<Uuid>| (seen.len() < all.len()).then_some(seen);
    let groups = groups.into_iter().map(|([own_terms, own_authors], units)| Group {
        units,
        terms: some(own_terms, &terms),
        authors: some(own_authors, &authors),
    });
    Ok(groups.filter(|group| group.terms.is_some() || group.authors.is_some()).collect())
}

/// Các nút từ `top` xuống có bài như [`carries_lost`].
async fn lost_below<D: Queries + Executor>(
    read: &D,
    tenant: &TenantContext,
    top: Uuid,
) -> Result<Vec<Uuid>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let mut lost = Vec::new();
    for group in groups(read, tenant, top).await? {
        let find = read.find::<EntryListing>().filter(carries_lost(read, &group));
        let units = find.select((EntryListing::ORG_ID,)).group_by(EntryListing::ORG_ID);
        lost.extend(units.all().await?.into_iter().map(|(unit,)| unit));
    }
    Ok(lost)
}

/// Bộ lọc `lost_links` của danh sách mục, ở nút `top` và các nút dưới. `scope`: phạm vi người gọi đọc được, để số nhóm tối đa chỉ tính nhóm
/// mà họ thấy.
pub(crate) async fn filter<D: Queries + Executor>(
    read: &D,
    tenant: &TenantContext,
    top: Option<Uuid>,
    scope: &(dyn Fn() -> Result<Cond<EntryListing>, Error> + Sync),
) -> Result<Cond<EntryListing>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let Some(top) = top else {
        return Err(Error::validation(vec![FieldError::new(
            "org_id",
            "required",
            "is required with `lost_links`",
        )]));
    };
    // Không nhóm nào: không mục nào (ID rỗng không có thật).
    let mut any = Cond::any().with(EntryListing::ID.eq(Uuid::nil()));
    let mut found = 0;
    for group in groups(read, tenant, top).await? {
        let here = read.find::<EntryListing>().filter(scope()?);
        if !here.filter(carries_lost(read, &group)).exists().await? {
            continue;
        }
        if found == GROUPS_MAX {
            tracing::warn!(
                limit = GROUPS_MAX,
                "posts of too many units lost their categories; the rest shows once these are done"
            );
            break;
        }
        found += 1;
        any = any.with(carries_lost(read, &group));
    }
    Ok(any)
}
