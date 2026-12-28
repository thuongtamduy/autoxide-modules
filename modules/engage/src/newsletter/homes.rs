//! Việc riêng của bản tin khi người vận hành tách một nhánh thành khách riêng hay gộp hai khách. Dòng, job và link trong thư do core
//! chuyển (`relocation.rs`, `links.rs`); ở đây là hai thứ core không biết:
//!
//! - **HMAC của địa chỉ** (danh sách không gửi, nhật ký đồng ý) tính bằng khoá của khách ghi ra nó. Người đã xoá dữ liệu chỉ còn lại
//!   HMAC nên không tính lại được: phải tra bằng khoá của MỌI khách mà dữ liệu từng ở (`address.rs`), không thì họ lại nhận thư. Bảng
//!   `engage_newsletter_home` nhớ các khách đó, chỉ có ID khách; nó được chép khi tách, gom lại khi gộp.
//! - **Người nhận đồng ý với người gửi cũ** ([`Arrived`]): đợt gửi dừng chờ người xem, phiên bản thông báo đã đọc thôi khớp.
//!
//! Việc này chạy theo một event, mà event không tới khi gói của khách nhận chưa có module này: [`Arrived::catch_up`] làm bù, từ dấu ghi trên chính
//! dòng dữ liệu, không cần biết đã lỡ event nào.

use std::collections::BTreeSet;
use std::sync::Arc;

use autoxide_kernel::db::{Col, Cond, Queries as _, Record, TenantKey};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext, TenantId, root_of};
use autoxide_kernel::time::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::entity::campaign_status::{FAILED, PAUSED, SCHEDULED, SENDING};
use super::entity::{Blocked, Campaign, Subscription};
use super::leave::REFUSED_ALL;
use super::rules::tenant_changed;
use super::sending::RunCampaign;
use super::service::NewsletterService;

/// Event của core, ghi ở khách NHẬN dữ liệu khi lượt tách / gộp đã xong.
pub(crate) const FINISHED: &str = "kernel.relocation_finished";

/// Giá trị của `notice_version` khi người đó đọc thông báo của khách khác, hay của một mục đích khách đã bỏ. Phiên bản thật bắt đầu từ 1.
pub(super) const FOREIGN_NOTICE: i32 = 0;

/// Số dòng chép xử lý mỗi câu lệnh khi gộp ([`settle_copies`]).
const COPIES_AT_ONCE: usize = 500;

/// Một khách mà dữ liệu của khách này từng ở (kể cả chính nó).
#[derive(Record, Clone, Debug, PartialEq, Eq)]
#[record(table = "engage_newsletter_home", scope = tenant)]
pub(crate) struct Home {
    pub tenant_id: TenantKey,
    pub home_id: Uuid,
}

/// Các khách có khoá đã băm địa chỉ trong dữ liệu của `tenant`, chính nó trước. Lần đầu thì ghi luôn chính nó: phải có dòng đó
/// TRƯỚC khi có dòng dữ liệu nào, để lượt tách / gộp sau này mang nó theo. Gọi ngoài transaction ghi.
pub(super) async fn homes(tenant: &TenantContext) -> Result<Vec<TenantId>, Error> {
    let own = tenant.id().as_uuid();
    let read = tenant.db().read_latest();
    let rows = read.find::<Home>().order_asc(Home::HOME_ID).all().await?;
    let mut found: Vec<Uuid> = rows.into_iter().map(|row| row.home_id).collect();
    if let Some(at) = found.iter().position(|id| *id == own) {
        found.swap(0, at);
    } else {
        remember(tenant, own).await?;
        found.insert(0, own);
    }
    Ok(found.into_iter().map(TenantId::from_uuid).collect())
}

async fn remember(tenant: &TenantContext, home_id: Uuid) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .insert(Home { tenant_id: TenantKey::new(tenant.id()), home_id })
        .on_conflict_do_nothing([Home::TENANT_ID.key(), Home::HOME_ID.key()])
        .exec()
        .await?;
    transaction.commit().await
}

/// Phần của payload `kernel.relocation_finished` mà module cần.
#[derive(Debug, Deserialize)]
struct Arriving {
    kind: String,
    source_tenant_id: Uuid,
}

/// Nghe [`FINISHED`] ở khách nhận: làm nốt những việc của bản tin mà chuyển dòng không làm được.
pub(crate) struct Arrived(pub Arc<NewsletterService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Arrived {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let arriving: Arriving =
            serde_json::from_value(event.payload.clone()).map_err(Error::internal)?;
        self.stop_campaigns(event, &arriving).await?;
        forget_notices(event, &arriving).await?;
        // Khách bị gộp có thể chưa bao giờ làm được bước này: phải bỏ trước khi dòng chép thành dòng của nút đang giữ.
        strip_copied_blocks(&event.tenant).await?;
        if arriving.kind == "merge" {
            settle_copies(&event.tenant, arriving.source_tenant_id).await?;
            keep_refusals_at_root(&event.tenant, None).await?;
        }
        Ok(())
    }
}

impl Arriving {
    /// Dòng vừa sang khách `tenant`, theo nút `org` của nó: tách thì mọi dòng; gộp thì dòng dưới nút mà khách bị gộp trở thành (cùng
    /// ID với khách đó).
    fn arrived<R: Record>(&self, tenant: &TenantContext, org: Col<R, Uuid>) -> Cond<R> {
        if self.kind == "merge" {
            let under = [OrgId::from_uuid(self.source_tenant_id)];
            Cond::all().with(OrgTree::subtree(tenant, &under, org))
        } else {
            Cond::all()
        }
    }
}

impl Arrived {
    /// Đợt gửi đang chạy hay đã hẹn mà vừa đổi khách thì dừng, chờ người của khách nhận xem rồi gửi tiếp.
    ///
    /// Người nhận đồng ý với người gửi CŨ, còn chân thư nay mang tên khách nhận. Vì vậy job của đợt gửi không đi theo dữ liệu
    /// (`relocation.rs`): không thư nào đi trước khi có người xem, và để yên thì đợt nằm "đang gửi" mãi mà không gửi gì.
    async fn stop_campaigns(&self, event: &Delivered, arriving: &Arriving) -> Result<(), Error> {
        let tenant = &event.tenant;
        let running = tenant
            .db()
            .read_latest()
            .find::<Campaign>()
            .filter(arriving.arrived(tenant, Campaign::ORG_ID))
            .filter(Campaign::STATUS.is_in([SCHEDULED.to_owned(), SENDING.to_owned()]))
            // Giao lại event sau khi người quản trị đã cho gửi tiếp: không dừng lần nữa.
            .filter(Campaign::UPDATED_AT.lte(event.occurred_at))
            .order_asc(Campaign::ID)
            .all()
            .await?;
        for campaign in running {
            let run = RunCampaign { campaign_id: campaign.id, run: campaign.run };
            self.stop(tenant, &run, &campaign.status).await?;
        }
        Ok(())
    }

    /// Làm bù cho khách `tenant` mọi lượt tách / gộp đã lỡ (`reconcile.rs`). Chạy khi không lỡ gì, hay chạy lại, thì không đổi gì.
    pub(crate) async fn catch_up(&self, tenant: &TenantContext) -> Result<(), Error> {
        // Đợt mà lượt gửi của nó do khách khác xếp: job đó không đi theo, nên không ai chạy nó nữa. Đợt của chính khách này thì job còn chờ.
        let own = Some(tenant.id().as_uuid());
        let find = tenant.db().read_latest();
        let stranded = find
            .find::<Campaign>()
            .filter(Campaign::STATUS.is_in([SCHEDULED.to_owned(), SENDING.to_owned()]))
            .filter(
                Cond::any()
                    .with(Campaign::RUN_TENANT_ID.is_null())
                    .with(Campaign::RUN_TENANT_ID.ne(own)),
            )
            .order_asc(Campaign::ID)
            .all()
            .await?;
        for campaign in stranded {
            let run = RunCampaign { campaign_id: campaign.id, run: campaign.run };
            self.stop(tenant, &run, &campaign.status).await?;
        }
        // Phiên bản thông báo thì không cần đổi: đăng ký nói thông báo đó của khách nào (`Subscription::read_notice`).
        strip_copied_blocks(tenant).await?;
        let root = root_of(tenant.id()).as_uuid();
        let units: Vec<(Uuid,)> = find
            .find::<Blocked>()
            .filter(copied())
            .filter(Blocked::ORG_ID.ne(root))
            .select((Blocked::ORG_ID,))
            .group_by(Blocked::ORG_ID)
            .all()
            .await?;
        for (unit,) in units {
            settle_copies(tenant, unit).await?;
        }
        // Chỉ lời từ chối ghi ở gốc của khách đã gộp vào đây. Dòng ở nút khác mà gốc không có là do người quản trị đã gỡ dòng ở gốc.
        let merged = homes(tenant).await?;
        let merged = merged.into_iter().map(|home| root_of(home).as_uuid()).collect();
        keep_refusals_at_root(tenant, Some(merged)).await
    }

    /// Dừng lượt `run` của một đợt đang ở `status`. Đợt đã hẹn thì hẹn lại, đợt đang gửi thì tiếp tục: đúng lệnh mỗi trạng thái nhận.
    async fn stop(
        &self,
        tenant: &TenantContext,
        run: &RunCampaign,
        status: &str,
    ) -> Result<(), Error> {
        let status = if status == SCHEDULED { FAILED } else { PAUSED };
        self.0.stop(tenant, run, status, tenant_changed().code()).await
    }
}

/// Dòng không gửi được core chép từ một nút trên nhánh đã tách.
pub(super) fn copied() -> Cond<Blocked> {
    Blocked::ORG_ID.expr().ne(Blocked::SET_AT_ORG_ID)
}

/// Phiên bản thông báo quyền riêng tư người đăng ký đã đọc là của khách CŨ. Khách nhận cũng có thể đang ở "phiên bản 1" với nội dung
/// khác: đổi sang [`FOREIGN_NOTICE`] để không bao giờ khớp nhầm, mà vẫn còn dấu là họ đồng ý qua một mục đích (`sending.rs`).
async fn forget_notices(event: &Delivered, arriving: &Arriving) -> Result<(), Error> {
    let tenant = &event.tenant;
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Subscription>()
        .set(Subscription::NOTICE_VERSION, Some(FOREIGN_NOTICE))
        .filter(arriving.arrived(tenant, Subscription::ORG_ID))
        .filter(Subscription::NOTICE_VERSION.is_not_null())
        // Giao lại event: đăng ký mới ở khách này đã đọc đúng thông báo của khách này.
        .filter(Subscription::UPDATED_AT.lte(event.occurred_at))
        .exec()
        .await?;
    transaction.commit().await
}

/// Dòng không gửi đặt ở nút TRÊN nhánh được core chép sang khách vừa tách (`binding_below`), để việc tách không gỡ lệnh chặn nào. Người
/// ở đó có thể chưa từng nhận gì của nhánh: khách mới chỉ cần nhận ra địa chỉ khi nó được đưa tới, nên chỉ giữ HMAC, bỏ email, ghi chú
/// và người đã ghi. Gói của khách không có module này thì job dọn mỗi đêm làm (`cleanup.rs`).
async fn strip_copied_blocks(tenant: &TenantContext) -> Result<(), Error> {
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Blocked>()
        .set(Blocked::EMAIL, None)
        .set(Blocked::NOTE, None)
        .set(Blocked::CREATED_BY, None)
        .filter(copied())
        .exec()
        .await?;
    transaction.commit().await
}

/// Dòng chép từ nút trên (`set_at_org_id` khác `org_id`) mà quay về khi gộp: khách nhận không còn dòng gốc của nó, tức đã gỡ hay ghi lại.
/// Giữ lệnh chặn (thà thiếu một thư). Dòng vốn ghi ở nút gốc của khách nhận thì trở về đó, vẫn ID cũ: nhánh thứ hai gộp về sau mang bản chép
/// cùng ID, nên core coi là một dòng; tạo dòng mới ở gốc thì lần gộp sau báo trùng khoá.
///
/// Dòng vốn ghi ở nút khác thì từ nay là dòng của chính nút đang giữ: để nguyên thì nó chiếm khoá duy nhất của một dòng ở nút cũ, và không ai ghi lại
/// được địa chỉ đó ở đấy. Nút đang giữ đã có dòng của mình cho cùng địa chỉ, cùng lý do thì bỏ dòng chép.
///
/// `unit`: nút mà khách bị gộp trở thành (mang ID của khách đó, là nút gốc của nó trước đây); dòng chép chỉ nằm ở đó.
async fn settle_copies(tenant: &TenantContext, unit: Uuid) -> Result<(), Error> {
    let root = root_of(tenant.id()).as_uuid();
    let transaction = tenant.db().begin_write().await?;
    transaction
        .update::<Blocked>()
        .set(Blocked::ORG_ID, root)
        .filter(Blocked::ORG_ID.eq(unit))
        .filter(Blocked::SET_AT_ORG_ID.eq(root))
        .exec()
        .await?;
    let copies: Vec<(Uuid, String, String)> = transaction
        .find::<Blocked>()
        .filter(Blocked::ORG_ID.eq(unit))
        .filter(Blocked::SET_AT_ORG_ID.ne(unit))
        .select((Blocked::ID, Blocked::EMAIL_HASH, Blocked::REASON))
        .all()
        .await?;
    // Theo lô: gộp vào một khách khác thì mọi dòng chép đều qua đây, từng dòng một thì quá hạn giao event.
    for copies in copies.chunks(COPIES_AT_ONCE) {
        let hashes = copies.iter().map(|(_, hash, _)| hash.clone());
        let own: BTreeSet<(String, String)> = transaction
            .find::<Blocked>()
            .filter(Blocked::SET_AT_ORG_ID.eq(unit))
            .filter(Blocked::EMAIL_HASH.is_in(hashes))
            .select((Blocked::EMAIL_HASH, Blocked::REASON))
            .all()
            .await?
            .into_iter()
            .collect();
        let (mut twice, mut kept) = (Vec::new(), Vec::new());
        // Hai dòng chép của cùng địa chỉ, cùng lý do từ hai nút trên khác nhau: chỉ một dòng ở lại.
        let mut taken = own;
        for (id, hash, reason) in copies {
            let list =
                if taken.insert((hash.clone(), reason.clone())) { &mut kept } else { &mut twice };
            list.push(*id);
        }
        transaction.delete::<Blocked>().filter(Blocked::ID.is_in(twice)).exec().await?;
        transaction
            .update::<Blocked>()
            .set(Blocked::SET_AT_ORG_ID, unit)
            .filter(Blocked::ID.is_in(kept))
            .exec()
            .await?;
    }
    transaction.commit().await
}

/// Mỗi lời từ chối mọi bản tin có một dòng ở nút gốc của khách này, như `leave.rs` ghi: gốc của khách vừa gộp vào nay là một nút dưới,
/// và nút đó có thể lại tách đi. `units`: chỉ xét dòng ở các nút này.
async fn keep_refusals_at_root(
    tenant: &TenantContext,
    units: Option<Vec<Uuid>>,
) -> Result<(), Error> {
    let root = root_of(tenant.id()).as_uuid();
    let transaction = tenant.db().begin_write().await?;
    let mut refused =
        transaction.find::<Blocked>().filter(Blocked::REASON.eq(REFUSED_ALL.to_owned()));
    if let Some(units) = units {
        refused = refused.filter(Blocked::ORG_ID.is_in(units.into_iter().chain([root])));
    }
    let refused: Vec<(Uuid, String)> =
        refused.select((Blocked::ORG_ID, Blocked::EMAIL_HASH)).all().await?;
    let mut missing: BTreeSet<&str> = refused.iter().map(|(_, hash)| hash.as_str()).collect();
    for (_, hash) in refused.iter().filter(|(org, _)| *org == root) {
        missing.remove(hash.as_str());
    }
    let rows = missing.into_iter().map(|hash| Blocked {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: root,
        set_at_org_id: root,
        email: None,
        email_hash: hash.to_owned(),
        reason: REFUSED_ALL.to_owned(),
        note: None,
        created_by: None,
        created_at: Timestamp::now(),
    });
    transaction
        .insert_many(rows)
        .on_conflict_do_nothing([
            Blocked::TENANT_ID.key(),
            Blocked::SET_AT_ORG_ID.key(),
            Blocked::EMAIL_HASH.key(),
            Blocked::REASON.key(),
        ])
        .exec()
        .await?;
    transaction.commit().await
}
