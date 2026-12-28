//! Dữ liệu về người mà module giữ: ai đã dùng khuyến mại ở đơn nào (chỉ ID khách, ID tài khoản), và ai soạn chương trình, tạo mã. Chỉ dùng database của khách thuê nên chạy cả khi module bị tắt.
//!
//! Xoá là gỡ ID khỏi dòng: lượt dùng và số tiền ở lại cho các con số của cửa hàng, không còn nói về ai. Người đó dùng tài khoản mới thì được tính như người mới.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use autoxide_kernel::db::{Col, Cond, Queries as _, Record};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::job::{EnqueueOptions, Job, JobContext, JobHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, Subject, SubjectData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::entity::{Batch, Code, Program, Use, UsedOrder, use_status};
use crate::service::PromotionService;

pub(crate) const CUSTOMER_MERGED: &str = "customers.customer_merged";
pub(crate) const CUSTOMER_DELETED: &str = "customers.customer_deleted";

/// Số dòng mỗi lần đối chiếu: vừa một câu hỏi `orders`.
const ASKED: u64 = 200;
/// Số lần như vậy mỗi job.
// Test chạy với vài lần, để phần làm tiếp được chạy thật.
const PAGES: usize = if cfg!(test) { 2 } else { 50 };

pub(crate) struct People;

async fn uses_json(tenant: &TenantContext, which: Cond<Use>) -> Result<Vec<Value>, Error> {
    let read = tenant.db().read_latest();
    let rows = read.find::<Use>().filter(which).order_asc(Use::ID).all().await?;
    let found = rows.into_iter().map(|row| {
        json!({
            "promotion_id": row.program_id,
            "order_id": row.order_id,
            "currency": row.currency,
            "discount_minor": row.amount_minor,
            "status": row.status,
            "at": row.created_at,
        })
    });
    Ok(found.collect())
}

/// Đơn của người này mà lượt dùng nằm ở khách thuê khác (nhánh bán đã tách khỏi nơi giữ chương trình): ở đây chỉ còn dòng của đơn.
async fn orders_json(
    tenant: &TenantContext,
    which: Cond<UsedOrder>,
    uses: Cond<Use>,
) -> Result<Vec<Value>, Error> {
    let read = tenant.db().read_latest();
    let known = read.find::<Use>().filter(uses).select((Use::ORDER_ID,)).all().await?;
    let known: BTreeSet<Uuid> = known.into_iter().map(|(order,)| order).collect();
    let rows = read.find::<UsedOrder>().filter(which).order_asc(UsedOrder::ID).all().await?;
    let found = rows.into_iter().filter(|row| !known.contains(&row.id)).map(|row| {
        json!({
            "order_id": row.id,
            "currency": row.currency,
            "discount_minor": row.discount_minor,
            "total_minor": row.total_minor,
            "status": row.status,
            "at": row.created_at,
        })
    });
    Ok(found.collect())
}

/// Gỡ các hồ sơ khách `gone` khỏi sổ, hay đổi sang hồ sơ `stays`. `forget`: chính người đó đòi xoá dữ liệu, nên bỏ cả tài khoản, như `orders` làm với đơn của họ.
pub(crate) async fn move_customer(
    tenant: &TenantContext,
    gone: &[Uuid],
    stays: Option<Uuid>,
    forget: bool,
) -> Result<(), Error> {
    let work = move || async move {
        let transaction = tenant.db().begin_write().await?;
        let gone = || gone.iter().copied().map(Some);
        // Cùng thứ tự khoá với `uses.rs`: dòng đơn trước, lượt dùng sau.
        let update = transaction.update::<UsedOrder>().set(UsedOrder::CUSTOMER_ID, stays);
        let update = if forget { update.set(UsedOrder::USER_ID, None) } else { update };
        update.filter(UsedOrder::CUSTOMER_ID.is_in(gone())).exec().await?;
        let update = transaction.update::<Use>().set(Use::CUSTOMER_ID, stays);
        let update = if forget { update.set(Use::USER_ID, None) } else { update };
        update.filter(Use::CUSTOMER_ID.is_in(gone())).exec().await?;
        transaction.commit().await
    };
    tenant.db().write_with_retry(work).await
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let programs = read.find::<Program>().filter(Program::CREATED_BY.eq(Some(user_id)));
        let codes = read.find::<Code>().filter(Code::CREATED_BY.eq(Some(user_id)));
        let batches = read.find::<Batch>().filter(Batch::CREATED_BY.eq(Some(user_id)));
        Ok(json!({
            "promotions_used": uses_json(tenant, Use::USER_ID.eq(Some(user_id))).await?,
            "orders_with_promotions": orders_json(
                tenant,
                UsedOrder::USER_ID.eq(Some(user_id)),
                Use::USER_ID.eq(Some(user_id)),
            )
            .await?,
            // Việc người này làm cho cửa hàng: chỉ con số.
            "promotions_drafted": programs.count().await?,
            "codes_added": codes.count().await?,
            "code_batches": batches.count().await?,
        }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn dấu để bỏ: người mua (theo đơn) và người soạn chương trình, thêm mã. Không nêu ID hồ sơ khách: nó không phải tài khoản.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        Ok(page.merge([
            page.read(read.find::<UsedOrder>(), UsedOrder::USER_ID).await?,
            page.read(read.find::<Use>(), Use::USER_ID).await?,
            page.read(read.find::<Program>(), Program::CREATED_BY).await?,
            page.read(read.find::<Batch>(), Batch::CREATED_BY).await?,
            page.read(read.find::<Code>(), Code::CREATED_BY).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    /// Tài khoản bị xoá.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<UsedOrder>().set(UsedOrder::USER_ID, None);
            update.filter(UsedOrder::USER_ID.eq(Some(user))).exec().await?;
            // Từng chương trình theo ID như mọi lệnh khoá nhiều chương trình.
            let find = transaction.find::<Program>().filter(Program::CREATED_BY.eq(Some(user)));
            for row in find.for_update().order_asc(Program::ID).all().await? {
                let update = transaction.update::<Program>().set(Program::CREATED_BY, None);
                update.filter(Program::ID.eq(row.id)).exec().await?;
            }
            let update = transaction.update::<Batch>().set(Batch::CREATED_BY, None);
            update.filter(Batch::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Code>().set(Code::CREATED_BY, None);
            update.filter(Code::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Use>().set(Use::USER_ID, None);
            update.filter(Use::USER_ID.eq(Some(user))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

// Email, số điện thoại không có ở đây: `customers` và `orders` giữ chúng, và nêu ID khách cho các module khác.
#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let Subject::Contact(id) = subject else { return Ok(Value::Null) };
        let uses = uses_json(tenant, Use::CUSTOMER_ID.eq(Some(*id))).await?;
        let (mine, theirs) = (UsedOrder::CUSTOMER_ID, Use::CUSTOMER_ID);
        let orders = orders_json(tenant, mine.eq(Some(*id)), theirs.eq(Some(*id))).await?;
        Ok(match uses.is_empty() && orders.is_empty() {
            true => Value::Null,
            false => json!({"promotions_used": uses, "orders_with_promotions": orders}),
        })
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Subject::Contact(id) = subject else { return Ok(()) };
        move_customer(tenant, &[*id], None, true).await
    }
}

/// Đơn, và hồ sơ khách cùng tài khoản mua đơn đó, như sổ này đang ghi; lượt của nó còn tính không.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Bought {
    order: Uuid,
    customer: Option<Uuid>,
    user: Option<Uuid>,
    counts: bool,
}

/// Khớp khách hàng ghi ở mọi dòng của sổ với `orders` và `customers`, từng phần mỗi job: sổ lớn tới đâu cũng làm hết, máy chủ dừng thì làm tiếp từ chỗ cũ.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct MatchBuyers {
    /// `false`: đang đi bảng đơn; `true`: bảng lượt dùng.
    uses: bool,
    after: Uuid,
}

impl Job for MatchBuyers {
    const KIND: &'static str = "promotions.match_buyers";
}

pub(crate) struct Matcher(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl JobHandler for Matcher {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let Some(tenant) = &job.tenant else { return Ok(()) };
        let mut at: MatchBuyers =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        for _ in 0..PAGES {
            match self.0.match_some(tenant, at).await? {
                Some(next) => at = next,
                None => return Ok(()),
            }
        }
        self.0.match_buyers(tenant, at).await
    }
}

/// Cột `column` đang là `value`, kể cả khi trống: trong SQL thì `= NULL` không bao giờ đúng.
fn same<R: Record>(column: Col<R, Option<Uuid>>, value: Option<Uuid>) -> Cond<R> {
    match value {
        Some(_) => column.eq(value),
        None => column.is_null(),
    }
}

impl PromotionService {
    /// Xếp job khớp người mua, từ đầu hay làm tiếp.
    pub(crate) async fn match_buyers(
        &self,
        tenant: &TenantContext,
        from: MatchBuyers,
    ) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, tenant, &from, EnqueueOptions::default()).await?;
        transaction.commit().await
    }

    /// Khớp một phần, trả chỗ làm tiếp; `None`: hết.
    async fn match_some(
        &self,
        tenant: &TenantContext,
        at: MatchBuyers,
    ) -> Result<Option<MatchBuyers>, Error> {
        let read = tenant.db().read_latest();
        if !at.uses {
            let find = read.find::<UsedOrder>().filter(UsedOrder::ID.gt(at.after));
            let named = Cond::any().with(UsedOrder::CUSTOMER_ID.is_not_null());
            let find = find.filter(named.with(UsedOrder::USER_ID.is_not_null()));
            let find = find.order_asc(UsedOrder::ID).limit(ASKED);
            let rows = find.all().await?;
            let Some(last) = rows.last().map(|row| row.id) else {
                return Ok(Some(MatchBuyers { uses: true, after: Uuid::nil() }));
            };
            let rows = rows.into_iter().map(|row| Bought {
                order: row.id,
                customer: row.customer_id,
                user: row.user_id,
                counts: row.status != use_status::RELEASED,
            });
            self.align_buyers(tenant, rows.collect()).await?;
            return Ok(Some(MatchBuyers { uses: false, after: last }));
        }
        let find = read.find::<Use>().filter(Use::ID.gt(at.after));
        let named = Cond::any().with(Use::CUSTOMER_ID.is_not_null());
        let find = find.filter(named.with(Use::USER_ID.is_not_null()));
        let find = find.order_asc(Use::ID).limit(ASKED);
        let rows = find.all().await?;
        let Some(last) = rows.last().map(|row| row.id) else { return Ok(None) };
        let rows = rows.into_iter().map(|row| Bought {
            order: row.order_id,
            customer: row.customer_id,
            user: row.user_id,
            counts: row.status != use_status::RELEASED,
        });
        self.align_buyers(tenant, rows.collect()).await?;
        Ok(Some(MatchBuyers { uses: true, after: last }))
    }

    /// Đơn đi cùng nút bán, và việc gộp hay xoá hồ sơ xảy ra ở đâu thì đơn ở đó được sửa, nên `orders` biết trước:
    /// - đơn không còn nêu hồ sơ khách: người đó đã đòi xoá dữ liệu, bỏ mọi dấu; đơn không còn nêu tài khoản thì bỏ tài khoản;
    /// - không thì theo hồ sơ mà đơn nêu, đã gộp thì theo hồ sơ ở lại;
    /// - hồ sơ hay đơn không tìm thấy thì ĐỂ NGUYÊN: có thể nó ở khách khác (nhánh đang tách). Bỏ ID là cho người đó thêm một lượt. Lượt đã trả thì không còn tính cho ai, nên bỏ được.
    ///
    /// Chỉ đổi hay bỏ, không bao giờ ghi ID vào chỗ đang trống: ID ở đó có thể vừa bị xoá.
    async fn align_buyers(
        &self,
        tenant: &TenantContext,
        rows: BTreeSet<Bought>,
    ) -> Result<(), Error> {
        let ids: BTreeSet<Uuid> = rows.iter().map(|row| row.order).collect();
        let ids: Vec<Uuid> = ids.into_iter().collect();
        let orders = self.orders.orders(tenant, &ids).await?;
        let orders: HashMap<Uuid, (Option<Uuid>, Option<Uuid>)> =
            orders.into_iter().map(|one| (one.id, (one.customer_id, one.user_id))).collect();
        // Người mua theo đơn, hay theo dòng này khi không thấy đơn.
        let named = |row: &Bought| match orders.get(&row.order) {
            Some(named) => *named,
            None if row.counts => (row.customer, row.user),
            None => (None, None),
        };
        let asked: BTreeSet<Uuid> = rows
            .iter()
            .filter(|row| row.customer.is_some())
            .filter_map(|row| named(row).0)
            .collect();
        let asked: Vec<Uuid> = asked.into_iter().collect();
        let mut known = HashMap::new();
        for ids in asked.chunks(customers::api::IDS_MAX) {
            known.extend(self.customers.customers(tenant, ids).await?);
        }
        for row in rows {
            let (customer, user) = named(&row);
            let Bought { order, customer: was, user: account, .. } = row;
            let stays = customer.filter(|_| was.is_some());
            let stays = stays.map(|id| known.get(&id).map_or(id, |customer| customer.id));
            let erased = was.is_some() && stays.is_none();
            let kept = account.filter(|_| !erased && user == account);
            if (stays, kept) == (was, account) {
                continue;
            }
            let work = move || async move {
                let transaction = tenant.db().begin_write().await?;
                // Chỉ sửa dòng còn đúng như lúc đọc: người đó có thể vừa bị xoá, và ID đã xoá không được ghi trở lại.
                let update = transaction.update::<UsedOrder>().set(UsedOrder::CUSTOMER_ID, stays);
                let update = update.set(UsedOrder::USER_ID, kept).filter(UsedOrder::ID.eq(order));
                let update = update.filter(same(UsedOrder::CUSTOMER_ID, was));
                update.filter(same(UsedOrder::USER_ID, account)).exec().await?;
                let update = transaction.update::<Use>().set(Use::CUSTOMER_ID, stays);
                let update = update.set(Use::USER_ID, kept).filter(Use::ORDER_ID.eq(order));
                let update = update.filter(same(Use::CUSTOMER_ID, was));
                update.filter(same(Use::USER_ID, account)).exec().await?;
                transaction.commit().await
            };
            tenant.db().write_with_retry(work).await?;
        }
        Ok(())
    }
}

/// `customers` gộp hai hồ sơ (lượt dùng cộng lại, nên gộp hồ sơ không cho thêm lượt nào), hay xoá hẳn một hồ sơ.
pub(crate) struct Customers(pub(crate) Arc<PromotionService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Customers {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let id =
            |name: &str| event.payload[name].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let tenant = &event.tenant;
        if event.name == CUSTOMER_DELETED {
            let gone = id("customer_id").or_else(|| id("id"));
            let gone = gone.ok_or_else(|| Error::internal("a deleted customer has no id"))?;
            let forget = event.payload["erased"].as_bool().unwrap_or(false);
            // Kèm các hồ sơ từng gộp vào nó: tin gộp có thể tới sau tin này, khi đó sổ còn mang ID cũ, mà ID cũ thì không ai xoá nữa.
            let merged = event.payload["merged_ids"].as_array().into_iter().flatten();
            let merged =
                merged.filter_map(|id| id.as_str().and_then(|raw| Uuid::parse_str(raw).ok()));
            let gone: Vec<Uuid> = merged.chain([gone]).collect();
            return move_customer(tenant, &gone, None, forget).await;
        }
        let (Some(gone), Some(stays)) = (id("merged_id"), id("customer_id")) else {
            return Err(Error::internal("the event of merged customers has no ids"));
        };
        // Hồ sơ ở lại có thể đã gộp tiếp vào hồ sơ khác mà event này tới muộn: hỏi hồ sơ cuối cùng.
        let last = self.0.customers.customers(tenant, &[gone]).await?;
        let stays = last.get(&gone).map_or(stays, |customer| customer.id);
        move_customer(tenant, &[gone], Some(stays), false).await
    }
}
