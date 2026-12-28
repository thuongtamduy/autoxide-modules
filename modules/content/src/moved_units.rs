//! Dời một nút trong cây tổ chức: bài ở đó còn gắn chuyên mục, thẻ, tác giả của nút không còn nằm trên nó, nên website của nó thôi hiện chúng
//! (`public_load.rs`: website chỉ thừa kế từ nút của nó và các nút trên).
//!
//! Không tự sửa. Bỏ dòng nối thì dời nhầm rồi dời lại là mất hết; đưa chuyên mục lên nút chung thì người quản lý nhánh cũ mất quyền sửa chuyên
//! mục của họ. Dòng nối ở lại (dời lại chỗ cũ là hiện lại), và người đăng bài của các nút đó nhận MỘT tin, kèm danh sách bài phải xem
//! (`GET /entries?lost_links=true`). Tách một nhánh thành khách riêng thì dòng nối kiểu này bị bỏ (`relocation_check.rs`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use autoxide_kernel::db::{AcceptedBy, Cond, Executor, Queries, Tenant};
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

/// Số nút tối đa một lượt lọc nêu trong câu truy vấn; sửa xong các nút này thì các nút sau hiện ra.
const UNITS_MAX: usize = 100;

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
        let span = Span::around(Timestamp::now(), FAILURES);
        let options = span.options(&format!("moved:{unit}"));
        let transaction = event.tenant.db().begin_write().await?;
        JobQueue::new("content")
            .enqueue(&transaction, &event.tenant, &TellMoved { unit }, options)
            .await?;
        transaction.commit().await
    }
}

struct ToMoved(Option<Arc<dyn Notifier>>);

#[autoxide_kernel::async_trait]
impl JobHandler for ToMoved {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.0, &job.tenant) else { return Ok(()) };
        let TellMoved { unit } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let units: Vec<Uuid> = lost_below(&tenant.db().read_latest(), tenant, unit)
            .await?
            .into_iter()
            .map(|lost| lost.unit)
            .collect();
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

/// Một nút có bài gắn thứ của nút không nằm trên nó.
struct Lost {
    unit: Uuid,
    /// Nút đó và các nút trên nó.
    chain: Vec<Uuid>,
}

/// Mục ở nút `lost` gắn chuyên mục, thẻ hay tác giả của một nút ngoài `lost.chain`.
fn carries_lost<D: Queries>(read: &D, lost: &Lost) -> Cond<EntryListing>
where
    Tenant: AcceptedBy<D::Access>,
{
    let chain = || lost.chain.iter().copied();
    let terms = read.sub(Term::ID).filter(!Term::ORG_ID.is_in(chain()));
    let terms = read.sub(EntryTerm::ENTRY_ID).filter(EntryTerm::TERM_ID.in_sub(terms));
    let authors = read.sub(Author::ID).filter(!Author::ORG_ID.is_in(chain()));
    let authors = read.sub(EntryAuthor::ENTRY_ID).filter(EntryAuthor::AUTHOR_ID.in_sub(authors));
    let either =
        Cond::any().with(EntryListing::ID.in_sub(terms)).with(EntryListing::ID.in_sub(authors));
    EntryListing::ORG_ID.eq(lost.unit).with(either)
}

/// Các nút từ `top` xuống có bài như [`carries_lost`]. Một câu mỗi nút CÓ bài: chỉ chạy sau khi dời nút, hay khi có người mở danh sách đó.
async fn lost_below<D: Queries + Executor>(
    read: &D,
    tenant: &TenantContext,
    top: Uuid,
) -> Result<Vec<Lost>, Error>
where
    Tenant: AcceptedBy<D::Access>,
{
    let below = OrgTree::descendants(read, tenant.id(), &[OrgId::from_uuid(top)]).await?;
    let below: HashSet<Uuid> = below.into_iter().map(|unit| unit.as_uuid()).collect();
    let used = read.find::<EntryListing>().select((EntryListing::ORG_ID,));
    let used = used.group_by(EntryListing::ORG_ID).all().await?;
    let mut units: Vec<Uuid> =
        used.into_iter().map(|(unit,)| unit).filter(|unit| below.contains(unit)).collect();
    units.sort_unstable();
    let ids: Vec<OrgId> = units.iter().copied().map(OrgId::from_uuid).collect();
    let mut chains: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (unit, over) in OrgTree::ancestors_of(read, tenant.id(), &ids).await? {
        chains.entry(unit.as_uuid()).or_default().push(over.as_uuid());
    }
    let root = root_of(tenant.id()).as_uuid();
    let mut found = Vec::new();
    for unit in units {
        let mut chain = chains.remove(&unit).unwrap_or_default();
        chain.extend([unit, root]);
        let lost = Lost { unit, chain };
        if read.find::<EntryListing>().filter(carries_lost(read, &lost)).exists().await? {
            found.push(lost);
        }
    }
    Ok(found)
}

/// Bộ lọc `lost_links` của danh sách mục, ở nút `top` và các nút dưới.
pub(crate) async fn filter<D: Queries + Executor>(
    read: &D,
    tenant: &TenantContext,
    top: Option<Uuid>,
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
    let lost = lost_below(read, tenant, top).await?;
    if lost.len() > UNITS_MAX {
        tracing::warn!(
            limit = UNITS_MAX,
            "posts of too many units lost their categories; the rest shows once these are done"
        );
    }
    // Không nút nào: không mục nào (ID rỗng không có thật).
    let none = Cond::any().with(EntryListing::ID.eq(Uuid::nil()));
    Ok(lost.iter().take(UNITS_MAX).fold(none, |any, lost| any.with(carries_lost(read, lost))))
}
