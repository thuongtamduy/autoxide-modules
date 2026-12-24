//! Lượt kiểm đầu ngày trên hàng ĐANG bán của một khách.
//!
//! - Bị cấm bán, giấy tờ hết hạn hay đã thôi dùng: ngừng bán đúng ngày. Ngày đó biết trước nên đã báo trước.
//! - Thiếu thông tin chưa từng có (gói luật vừa bật trên cửa hàng đang chạy, quy tắc mới, danh mục vừa xếp nhóm): báo ngay hôm thấy,
//!   và cho `APP_CATALOG_RULES_GRACE_DAYS` ngày bổ sung kể từ hôm đó. Mặc định 0: chính lượt thấy thiếu ngừng bán luôn.
//!
//! Chạy lại không đổi gì: mọi quyết định tính lại sau khi khoá sản phẩm, và hàng đã ngừng bán thì không còn trong danh sách.

use std::collections::HashMap;

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Actor, Change, Event};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Date, Timestamp};
use uuid::Uuid;

use super::entity::{IssueProblem, PAUSED, STOPPED, SaleIssue, WAITING, WARNED};
use super::evaluate::{self, Flaw, Problem};
use super::events::{ProductSaleAtRisk, ProductStoppedByRules, SaleProblemSnapshot};
use super::{horizon, notice};
use crate::attributes::values;
use crate::config::Shop;
use crate::entity::Product;
use crate::events::{ProductStatusChanged, product_subject};
use crate::options;
use crate::price_spans;
use crate::products::{ProductFull, ProductService, Status, assemble, assemble_one};
use crate::rules::applied::{self, Conditions, Subject};
use crate::versions;

/// Kết quả một lô: ID cuối đã xét (`None`: hết), số hàng vừa bị ngừng, số hàng xét bị lỗi.
#[derive(Debug, Default)]
pub(crate) struct Checked {
    pub last: Option<Uuid>,
    pub stopped: usize,
    pub failed: usize,
}

impl ProductService {
    /// Xét một lô tối đa `batch` hàng đang bán có ID sau `after`. Hàng nào lỗi thì ghi log rồi xét tiếp hàng sau: một sản phẩm hỏng
    /// không che các sản phẩm đứng sau nó.
    pub(crate) async fn check_on_sale(
        &self,
        tenant: &TenantContext,
        after: Uuid,
        batch: u64,
    ) -> Result<Checked, Error> {
        let shop = self.shops.of(tenant).await?;
        // Kết quả dẫn tới ghi: đọc database chính.
        let read = tenant.db().read_latest();
        let on_sale = Product::STATUS.eq(Status::Active.as_str().to_owned());
        let find = read.find::<Product>().filter(on_sale).filter(Product::ID.gt(after));
        let rows = find.order_asc(Product::ID).limit(batch).all().await?;
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let mut checked = Checked { last: ids.last().copied(), ..Checked::default() };
        if ids.is_empty() {
            return Ok(checked);
        }
        match self.check_rows(tenant, &shop, rows.clone()).await {
            Ok((stopped, failed)) => (checked.stopped, checked.failed) = (stopped, failed),
            // Đọc cả lô không được vì một hàng có dữ liệu hỏng: xét từng hàng, để hàng đó không che các hàng khác.
            Err(error) => {
                tracing::warn!(%error, "checking a batch of products on sale failed; they are checked one by one");
                for row in rows {
                    let id = row.id;
                    match self.check_rows(tenant, &shop, vec![row]).await {
                        Ok((stopped, failed)) => {
                            checked.stopped += stopped;
                            checked.failed += failed;
                        }
                        Err(error) => {
                            checked.failed += 1;
                            tracing::error!(product_id = %id, %error, "checking whether a product may stay on sale failed");
                        }
                    }
                }
            }
        }
        Ok(checked)
    }

    /// Xét các hàng `rows`. Trả số hàng vừa bị ngừng, số hàng xét bị lỗi; lỗi khi đọc lô thì cả lô chưa xét gì.
    async fn check_rows(
        &self,
        tenant: &TenantContext,
        shop: &Shop,
        rows: Vec<Product>,
    ) -> Result<(usize, usize), Error> {
        let read = tenant.db().read_latest();
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        let (mut stopped_count, mut failed) = (0, 0);
        let mut products = assemble(&read, rows).await?;
        let mut attributes = values::of_products(&read, ids.clone()).await?;
        for full in &mut products {
            full.attributes = attributes.remove(&full.product.id).unwrap_or_default();
        }
        let subjects: Vec<Subject<'_>> = products.iter().map(Subject::from).collect();
        let conditions = applied::load(&read, tenant, shop, &subjects).await?;
        let find = read.find::<SaleIssue>().filter(SaleIssue::PRODUCT_ID.is_in(ids));
        let issues = find.all().await?.into_iter().map(|issue| (issue.product_id, issue));
        let issues: HashMap<Uuid, SaleIssue> = issues.collect();
        for full in &products {
            let id = full.product.id;
            let Some(conditions) = conditions.get(&id) else { continue };
            let until = horizon(shop, conditions.today);
            let problems = evaluate::problems(full, conditions, until);
            // Thường không có gì để ghi: không mở transaction, không giữ khoá sản phẩm nào.
            let settled = match Verdict::of(shop, full, conditions, &problems, issues.get(&id)) {
                Ok(verdict) if verdict.nothing_new(issues.get(&id)) => continue,
                Ok(_) => {
                    let attempt = || self.settle_one(tenant, shop, id);
                    tenant.db().write_with_retry(attempt).await
                }
                Err(error) => Err(error),
            };
            match settled {
                Ok(stopped) => stopped_count += usize::from(stopped),
                Err(error) => {
                    failed += 1;
                    tracing::error!(product_id = %id, %error, "checking whether a product may stay on sale failed");
                }
            }
        }
        Ok((stopped_count, failed))
    }

    /// Khoá sản phẩm `id`, xét lại, rồi ngừng bán, ghi cảnh báo hay bỏ cảnh báo. Trả `true` khi vừa ngừng bán.
    async fn settle_one(
        &self,
        tenant: &TenantContext,
        shop: &Shop,
        id: Uuid,
    ) -> Result<bool, Error> {
        let transaction = tenant.db().begin_write().await?;
        let on_sale = Product::STATUS.eq(Status::Active.as_str().to_owned());
        let find = transaction.find::<Product>().filter(Product::ID.eq(id)).filter(on_sale);
        // Vừa được ngừng bán ở nơi khác: không còn gì để làm.
        let Some(product) = find.for_update().one().await? else {
            transaction.rollback().await?;
            return Ok(false);
        };
        let full = assemble_one(&transaction, product).await?;
        let conditions = applied::one(&transaction, tenant, shop, &full).await?;
        let today = conditions.today;
        let problems = evaluate::problems(&full, &conditions, horizon(shop, today));
        let find = transaction.find::<SaleIssue>().filter(SaleIssue::PRODUCT_ID.eq(id));
        // Khoá dòng: lượt báo (`notice.rs`) đang đánh dấu nó thì chờ, để không ghi đè dấu "đã báo" bằng bản cũ.
        let known = find.for_update().one().await?;
        let verdict = Verdict::of(shop, &full, &conditions, &problems, known.as_ref())?;
        if verdict.nothing_new(known.as_ref()) {
            transaction.rollback().await?;
            return Ok(false);
        }
        if let Some(known) = &known {
            transaction.delete::<SaleIssue>().filter(SaleIssue::ID.eq(known.id)).exec().await?;
        }
        if verdict.problems.is_empty() {
            transaction.commit().await?;
            return Ok(false);
        }
        let stopping = verdict.stop_on.is_some_and(|stop_on| stop_on <= today);
        let now = Timestamp::now();
        let issue = SaleIssue {
            id: known.as_ref().map_or_else(Uuid::now_v7, |known| known.id),
            tenant_id: TenantKey::new(tenant.id()),
            org_id: full.product.org_id,
            product_id: id,
            state: verdict.state(today).to_owned(),
            stop_on: verdict.stop_on.unwrap_or(today).max(today),
            problems: options::to_json(&verdict.problems)?,
            reason: verdict
                .stop_on
                .and_then(|day| notice::leading(&verdict.problems, day.max(today))),
            notice_id: verdict.notice_id(today, known.as_ref()),
            created_at: known.as_ref().map_or(now, |known| known.created_at),
            updated_at: now,
        };
        transaction.insert(issue).exec().await?;
        let snapshots = |wanted: &dyn Fn(&IssueProblem) -> bool| {
            let live = verdict.problems.iter().filter(|one| one.gone_on.is_none());
            let wanted = live.filter(|one| wanted(one));
            wanted.map(SaleProblemSnapshot::from).collect::<Vec<_>>()
        };
        let (org_id, product_id) = (full.product.org_id, id);
        if stopping {
            let problems = snapshots(&|one| one.stop_on <= today);
            self.stop(&transaction, tenant, shop, full).await?;
            let event = ProductStoppedByRules { org_id, product_id, stopped_on: today, problems };
            self.tell(&transaction, tenant, id, &event).await?;
        } else if let Some(stop_on) = verdict.stop_on {
            let event =
                ProductSaleAtRisk { org_id, product_id, stop_on, problems: snapshots(&|_| true) };
            self.tell(&transaction, tenant, id, &event).await?;
        }
        transaction.commit().await?;
        Ok(stopping)
    }

    /// Ngừng bán `before` (đã khoá, đang bán) do hệ thống. Chỉ trạng thái và phiên bản đổi.
    async fn stop(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        shop: &Shop,
        before: ProductFull,
    ) -> Result<(), Error> {
        // Sổ giá chốt theo tình trạng bán lúc giá tới giờ: ghi phần đã tới giờ trước khi đổi trạng thái, như mọi lệnh sửa.
        let product = self.settled(transaction, tenant, before.product.clone()).await?;
        let before = ProductFull { product, ..before };
        let mut after = before.clone();
        let update = transaction
            .update::<Product>()
            .set(Product::STATUS, Status::Inactive.as_str().to_owned())
            .set(Product::UPDATED_AT, Timestamp::now())
            .filter(Product::ID.eq(before.product.id));
        update.exec().await?;
        after.product.status = Status::Inactive.as_str().to_owned();
        // Giá của hàng ngừng bán không còn trong danh sách sắp theo giá.
        price_spans::sync(transaction, tenant, &[before.product.id], Timestamp::now()).await?;
        after.product.updated_at = Timestamp::now();
        versions::keep_product(transaction, tenant, shop, Some(&before), &after).await?;
        let change = Change::updated(before.snapshot(), after.snapshot());
        self.tell(transaction, tenant, before.product.id, &ProductStatusChanged(change)).await
    }

    async fn tell<E: Event>(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        product_id: Uuid,
        event: &E,
    ) -> Result<(), Error> {
        let subject = product_subject(product_id);
        self.outbox.record(transaction, tenant, Actor::system(), subject, event).await
    }
}

/// Phải làm gì với một hàng đang bán.
struct Verdict {
    /// Ngày phải ngừng bán; `None`: không thiếu gì trong khoảng báo trước.
    stop_on: Option<Date>,
    /// Thứ đang thiếu, rồi thứ [`unmet`] nhớ lại.
    problems: Vec<IssueProblem>,
}

impl Verdict {
    fn of(
        shop: &Shop,
        full: &ProductFull,
        conditions: &Conditions,
        problems: &[Problem],
        known: Option<&SaleIssue>,
    ) -> Result<Verdict, Error> {
        let today = conditions.today;
        let known = known.map(|issue| options::from_json::<Vec<IssueProblem>>(&issue.problems));
        let mut known = known.transpose()?.unwrap_or_default();
        known.retain(|one| !one.forgotten(today));
        let live = problems.iter().map(|problem| {
            let since = known.iter().find(|one| one.key == problem.key);
            let since = since.map_or(today, |one| one.counted_since(today));
            let extra = since.checked_add_days(shop.grace_days).unwrap_or(since);
            IssueProblem {
                key: problem.key.clone(),
                code: problem.code().to_owned(),
                rules: problem.duties.iter().map(|duty| duty.code.clone()).collect(),
                since,
                stop_on: if problem.at_once() { problem.from } else { problem.from.max(extra) },
                gone_on: None,
            }
        });
        let mut live: Vec<IssueProblem> = live.collect();
        let stop_on = live.iter().map(|one| one.stop_on).min();
        let left = unmet(&known, full, conditions).into_iter();
        live.extend(left.filter(|one| !problems.iter().any(|problem| problem.key == one.key)));
        Ok(Verdict { stop_on, problems: live })
    }

    fn state(&self, today: Date) -> &'static str {
        match self.stop_on {
            None => PAUSED,
            Some(stop_on) if stop_on <= today => STOPPED,
            Some(_) => WARNED,
        }
    }

    /// Dấu báo của dòng sắp ghi. Ngừng bán: luôn là chuyện mới. Sắp ngừng: mỗi ngày ngừng báo một lần, nên ngày không đổi thì giữ dấu cũ dù
    /// thứ còn thiếu có đổi.
    fn notice_id(&self, today: Date, known: Option<&SaleIssue>) -> Option<Uuid> {
        let stop_on = self.stop_on?;
        let same =
            known.filter(|one| stop_on > today && one.state == WARNED && one.stop_on == stop_on);
        Some(same.and_then(|one| one.notice_id).unwrap_or(WAITING))
    }

    /// Đã ghi đúng như thế rồi. Tới ngày ngừng thì luôn phải làm: hàng vẫn đang bán.
    fn nothing_new(&self, known: Option<&SaleIssue>) -> bool {
        let today = applied::today();
        let Some(known) = known else { return self.problems.is_empty() };
        let state = self.state(today);
        state != STOPPED
            && known.state == state
            // Dòng cảnh báo có trước khi có thông báo: ghi lại một lần để nó được báo.
            && (state != WARNED || known.notice_id.is_some())
            && self.stop_on.is_none_or(|stop_on| stop_on == known.stop_on)
            && options::to_json(&self.problems).is_ok_and(|json| json == known.problems)
    }
}

/// Quy tắc vắng mặt quá chừng này ngày thì lần đòi sau là chuyện mới: báo trước và cho đủ hạn như lần đầu. Bằng hạn bổ sung dài nhất.
const FORGET_DAYS: i64 = 90;

impl IssueProblem {
    fn forgotten(&self, today: Date) -> bool {
        self.gone_on.is_some_and(|gone_on| today.days_since(gone_on) > FORGET_DAYS)
    }

    /// Tính hạn bổ sung từ ngày nào, khi hôm nay `today` nó đang bị đòi. Đã từng thôi bị đòi: lùi `today` đúng số ngày đã dùng, tính cả hai
    /// đầu, nên rút ra đặt lại trong cùng một ngày cũng mất một ngày.
    fn counted_since(&self, today: Date) -> Date {
        match self.gone_on {
            Some(gone_on) => {
                let used = gone_on.days_since(self.since).max(0) + 1;
                today.checked_sub_days(used).unwrap_or(self.since)
            }
            None => self.since,
        }
    }
}

/// Trong `known`, thứ phải nhớ lại, kèm ngày thôi bị đòi: thứ chưa được bổ sung TRONG LÚC đang bị đòi. Điền vào lúc quy tắc vắng mặt thì chưa
/// tính: xoá đi được ngay. Cấm bán và giấy hết hạn không có hạn bổ sung nên không cần nhớ.
pub(super) fn unmet(
    known: &[IssueProblem],
    full: &ProductFull,
    conditions: &Conditions,
) -> Vec<IssueProblem> {
    let at_once = [Flaw::Banned.as_str(), Flaw::Expired.as_str()];
    let today = conditions.today;
    let left = known.iter().filter(|one| {
        !at_once.contains(&one.code.as_str())
            && !one.forgotten(today)
            && !evaluate::met(full, conditions, &one.key)
    });
    left.map(|one| IssueProblem { gone_on: one.gone_on.or(Some(today)), ..one.clone() }).collect()
}
