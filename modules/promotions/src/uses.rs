//! Sổ lượt dùng: lấy lượt lúc đặt đơn, trả lượt khi đơn không thành hay bị huỷ. CHỖ DUY NHẤT đổi `used_count`, `used_minor`.
//!
//! - **Tranh lượt cuối:** mọi con số đọc lại sau khi đã khoá dòng chương trình, nên hai đơn không cùng thấy còn một lượt.
//! - **Gọi lại:** một đơn một dòng `promotions_order`, xếp hàng theo khoá của đơn; lệnh lấy hay trả lần thứ hai không đổi gì.
//! - **Trả trước khi lấy:** `orders` có thể bỏ một lần đặt trong lúc lệnh lấy lượt của nó còn trên đường. Lệnh trả để lại dấu, và lệnh lấy tới sau bị từ chối.
//! - **Đơn đang ở đâu** thì hỏi `orders` chứ không tin thứ tự event: event tới lộn xộn hay tới hai lần cũng ra cùng kết quả.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, sum};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::Actor;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::scope;
use orders::api::{DiscountUse, OrderInfo};
use uuid::Uuid;

use crate::entity::{Code, Program, Use, UsedOrder, use_status};
use crate::errors::offer_changed;
use crate::events::{ProgramUsedUp, program_subject};
use crate::offers::load::{counted, had_first, of_buyer, per_buyer, switched_off, usable};
use crate::people::move_customer;
use crate::programs::is_live;
use crate::service::PromotionService;

/// Đơn chưa thành sau chừng này mà `orders` không biết nó: lần đặt đã bị bỏ.
const LOST: Duration = Duration::from_hours(1);
/// Dấu "đã trả trước khi lấy" giữ chừng này: lệnh lấy lượt đi lạc không thể tới muộn hơn.
const MARK_KEPT: Duration = Duration::from_days(7);
/// Số đơn hỏi `orders` mỗi lần.
const ASKED: u64 = 200;
/// Ngân sách đã dùng tới chừng này phần trăm thì coi như hết: phần còn lại hiếm khi đủ cho một đơn.
const NEARLY: i128 = 95;
const USUAL: i128 = 3;

/// Tên khoản giảm trong đơn: chương trình, và mã đã mở nó.
pub(crate) fn reference(program: Uuid, code: Option<Uuid>) -> String {
    code.map_or_else(|| program.to_string(), |code| format!("{program}:{code}"))
}

pub(crate) fn from_reference(raw: &str) -> Option<(Uuid, Option<Uuid>)> {
    let (program, code) = match raw.split_once(':') {
        Some((program, code)) => (program, Some(Uuid::parse_str(code).ok()?)),
        None => (raw, None),
    };
    Some((Uuid::parse_str(program).ok()?, code))
}

/// Phần của một chương trình trong một đơn.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    code: Option<Uuid>,
    amount: i64,
    base: i64,
    on_shipping: bool,
}

fn wanted(uses: &DiscountUse<'_>) -> Result<BTreeMap<Uuid, Wanted>, Error> {
    let mut all = BTreeMap::new();
    for one in uses.discounts {
        let Some((program, code)) = one.reference.as_deref().and_then(from_reference) else {
            return Err(Error::internal("an order has a discount this module did not offer"));
        };
        let own = Wanted {
            code,
            amount: one.amount_minor,
            base: one.base_minor.unwrap_or_default(),
            on_shipping: one.on_shipping,
        };
        if all.insert(program, own).is_some() {
            return Err(Error::internal("an order has the same promotion twice"));
        }
    }
    Ok(all)
}

/// Hết lượt, hay gần hết tiền: đã dùng 95%, hoặc phần còn lại không đủ cho một đơn trung bình (tính khi đã có vài đơn, để một đơn lớn đầu tiên không thành báo động).
pub(crate) fn is_used_up(program: &Program) -> bool {
    program.max_uses.is_some_and(|most| program.used_count >= most)
        || program.budget_minor.is_some_and(|budget| {
            let (budget, used) = (i128::from(budget), i128::from(program.used_minor));
            let count = i128::from(program.used_count);
            used * 100 >= budget * NEARLY || (count >= USUAL && (budget - used) * count < used)
        })
}

/// Khoá của một đơn: đơn chưa có dòng nào thì không có gì để khoá.
async fn lock_order(transaction: &TenantTx, order: Uuid) -> Result<Option<UsedOrder>, Error> {
    transaction.lock_key(&format!("promotions.order:{order}")).await?;
    let find = transaction.find::<UsedOrder>().filter(UsedOrder::ID.eq(order));
    find.for_update().one().await
}

/// "Đơn đầu tiên" chỉ một đơn được: `orders` không thấy các đơn khác đang đặt dở của cùng người này, sổ này thì thấy.
///
/// Khoá người mua SAU khi đã khoá các chương trình, và không ai giữ khoá này mà chờ một chương trình, nên không chờ vòng.
async fn only_first(transaction: &TenantTx, uses: &DiscountUse<'_>) -> Result<(), Error> {
    let mine = of_buyer(uses.customer_id, uses.user_id).ok_or_else(offer_changed)?;
    for id in [uses.customer_id, uses.user_id].into_iter().flatten() {
        transaction.lock_key(&format!("promotions.first:{id}")).await?;
    }
    // Đơn đang đặt chưa có lượt nào trong sổ.
    match had_first(transaction, mine).await? {
        true => Err(offer_changed()),
        false => Ok(()),
    }
}

/// Khoá chính của dấu "đã trả trước khi lấy" của đơn `order`. Khác ID của đơn: dấu ở lại khách cũ khi tách, và lúc gộp về nó không được chiếm chỗ của dòng đơn thật.
fn mark_id(order: Uuid) -> Uuid {
    Uuid::from_u128(order.as_u128() ^ 0x5052_4f4d_4f5f_4d41_524b_5f52_454c_4541)
}

/// Đơn đang ở đâu, theo cách sổ này gọi.
fn status_of(order: &OrderInfo) -> &'static str {
    match order.status.as_str() {
        "cancelled" => use_status::RELEASED,
        "delivered" | "completed" => use_status::USED,
        _ => use_status::HELD,
    }
}

/// Hỏi mấy lần rồi mới tin là không có hồ sơ.
const ASKS: usize = 3;

impl PromotionService {
    /// Đơn `order` lấy lượt của mọi khoản giảm của nó, tất cả hay không gì cả.
    pub(crate) async fn take_uses(
        &self,
        tenant: &TenantContext,
        order: Uuid,
        uses: DiscountUse<'_>,
    ) -> Result<(), Error> {
        let wanted = &wanted(&uses)?;
        if wanted.is_empty() {
            return Ok(());
        }
        // Hồ sơ vừa được gộp vào hồ sơ khác thì lượt tính cho hồ sơ ở lại; event gộp có thể đã tới trước đơn này.
        let known = match uses.customer_id {
            Some(id) => self.customer_now(tenant, id).await?,
            None => None,
        };
        let mut uses = uses;
        uses.customer_id = known.or(uses.customer_id);
        let uses = &uses;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            match lock_order(&transaction, order).await? {
                // Lần đặt này đã bị bỏ.
                Some(row) if row.status == use_status::RELEASED => return Err(offer_changed()),
                Some(_) => return Ok(()),
                None => {}
            }
            let mark = transaction.find::<UsedOrder>().filter(UsedOrder::ID.eq(mark_id(order)));
            if mark.exists().await? {
                return Err(offer_changed());
            }
            let now = Timestamp::now();
            let org = uses.org_id.as_uuid();
            let discounts = wanted.values().map(|one| one.amount);
            let row = UsedOrder {
                id: order,
                tenant_id: TenantKey::new(tenant.id()),
                org_id: org,
                customer_id: uses.customer_id,
                user_id: uses.user_id,
                currency: uses.currency.code().to_owned(),
                total_minor: uses.total_minor,
                discount_minor: crate::sums::add(uses.currency, discounts)?,
                status: use_status::HELD.to_owned(),
                placed: false,
                taken_at: Some(now),
                created_at: now,
                updated_at: now,
            };
            transaction.insert(row).exec().await?;
            let chain = scope::chain(&transaction, tenant, org).await?;
            let ids = wanted.keys().copied();
            let find = transaction.find::<Program>().filter(Program::ID.is_in(ids.clone()));
            let programs = find.for_update().order_asc(Program::ID).all().await?;
            if programs.len() != wanted.len() {
                return Err(offer_changed());
            }
            let off = switched_off(&transaction, &chain, ids).await?;
            for program in &programs {
                let open = is_live(program, now)
                    && chain.contains(&program.org_id)
                    && !off.contains(&program.id)
                    && program.currency == uses.currency.code();
                if !open {
                    return Err(offer_changed());
                }
                self.take_program(&transaction, tenant, program, &wanted[&program.id], uses)
                    .await?;
            }
            if programs.iter().any(|program| program.first_order) {
                only_first(&transaction, uses).await?;
            }
            self.take_codes(&transaction, wanted, uses, now).await?;
            let rows = wanted.iter().map(|(program, one)| Use {
                id: Uuid::now_v7(),
                tenant_id: TenantKey::new(tenant.id()),
                program_id: *program,
                code_id: one.code,
                order_id: order,
                unit_id: org,
                customer_id: uses.customer_id,
                user_id: uses.user_id,
                currency: uses.currency.code().to_owned(),
                base_minor: one.base,
                amount_minor: one.amount,
                on_shipping: one.on_shipping,
                status: use_status::HELD.to_owned(),
                created_at: now,
                updated_at: now,
            });
            transaction.insert_many(rows).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        // Lượt đã ghi: lỗi từ đây không được làm hỏng đơn, và lượt khớp hằng tuần vẫn chữa.
        if let Some(known) = known
            && let Err(error) = self.follow_customer(tenant, known).await
        {
            tracing::warn!(%order, %error, "could not check the customer of an order again");
        }
        Ok(())
    }

    /// Hồ sơ mà `id` đang trỏ tới: chính nó, hay hồ sơ nó đã gộp vào. `None`: không có hồ sơ đó.
    async fn customer_now(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Uuid>, Error> {
        // `customers` xem sổ gộp trước, hồ sơ sau: hồ sơ được gộp xong đúng giữa hai câu thì vắng ở cả hai. Vắng thật thì lần nào cũng vắng; vắng vì gộp thì lần sau thấy hồ sơ ở lại (hụt nữa
        // là vì nó vừa gộp tiếp).
        for _ in 0..ASKS {
            let found = self.customers.customers(tenant, &[id]).await?;
            if let Some(customer) = found.get(&id) {
                return Ok(Some(customer.id));
            }
        }
        Ok(None)
    }

    /// Hồ sơ `known` bị gộp hay xoá đúng lúc lượt đang được ghi thì event có thể đã tới TRƯỚC khi lượt có trong sổ, và không tới lần nữa. Hỏi lại sau khi ghi: đổi trước lúc hỏi thì thấy ở
    /// đây, đổi sau lúc hỏi thì event tới sau, khi lượt đã có.
    async fn follow_customer(&self, tenant: &TenantContext, known: Uuid) -> Result<(), Error> {
        match self.customer_now(tenant, known).await? {
            Some(now) if now == known => Ok(()),
            Some(now) => move_customer(tenant, &[known], Some(now), false).await,
            // Hồ sơ vừa bị xoá, mà không biết là cửa hàng xoá hay chính người đó đòi xoá: bỏ cả tài khoản.
            None => move_customer(tenant, &[known], None, true).await,
        }
    }

    /// Thêm một lượt vào `program` đã khoá, nếu còn.
    async fn take_program(
        &self,
        transaction: &TenantTx,
        tenant: &TenantContext,
        program: &Program,
        wanted: &Wanted,
        uses: &DiscountUse<'_>,
    ) -> Result<(), Error> {
        let used_minor = crate::sums::add(uses.currency, [program.used_minor, wanted.amount])?;
        let after = Program { used_count: program.used_count + 1, used_minor, ..program.clone() };
        if program.max_uses.is_some_and(|most| after.used_count > most)
            || program.budget_minor.is_some_and(|budget| after.used_minor > budget)
        {
            return Err(offer_changed());
        }
        if let Some(most) = per_buyer(program) {
            let mine = of_buyer(uses.customer_id, uses.user_id).ok_or_else(offer_changed)?;
            let find = transaction.find::<Use>().filter(mine).filter(counted());
            if find.filter(Use::PROGRAM_ID.eq(program.id)).count().await? >= most {
                return Err(offer_changed());
            }
        }
        set_counts(transaction, &after).await?;
        if is_used_up(&after) && !is_used_up(program) {
            let event = ProgramUsedUp {
                id: program.id,
                org_id: program.org_id,
                used_count: after.used_count,
                used_minor: after.used_minor,
            };
            let (actor, subject) = (Actor::system(), program_subject(program.id));
            self.outbox.record(transaction, tenant, actor, subject, &event).await?;
        }
        Ok(())
    }

    /// Thêm một lượt vào từng mã, theo thứ tự ID. Chương trình của chúng đã khoá.
    async fn take_codes(
        &self,
        transaction: &TenantTx,
        wanted: &BTreeMap<Uuid, Wanted>,
        uses: &DiscountUse<'_>,
        now: Timestamp,
    ) -> Result<(), Error> {
        let opened: BTreeMap<Uuid, Uuid> =
            wanted.iter().filter_map(|(program, one)| Some((one.code?, *program))).collect();
        if opened.is_empty() {
            return Ok(());
        }
        let find = transaction.find::<Code>().filter(Code::ID.is_in(opened.keys().copied()));
        let codes = find.for_update().order_asc(Code::ID).all().await?;
        if codes.len() != opened.len() {
            return Err(offer_changed());
        }
        for code in codes {
            let full = code.max_uses.is_some_and(|most| code.used_count >= most);
            if full || !usable(&code, now) || opened.get(&code.id) != Some(&code.program_id) {
                return Err(offer_changed());
            }
            if let Some(most) = code.max_uses_per_buyer {
                let mine = of_buyer(uses.customer_id, uses.user_id).ok_or_else(offer_changed)?;
                let find = transaction.find::<Use>().filter(mine).filter(counted());
                if find.filter(Use::CODE_ID.eq(Some(code.id))).count().await? >= most {
                    return Err(offer_changed());
                }
            }
            // `updated_at` là phiên bản của phần người ta sửa: một lượt dùng không làm hỏng lệnh sửa đang mở.
            let update = transaction.update::<Code>().set(Code::USED_COUNT, code.used_count + 1);
            update.filter(Code::ID.eq(code.id)).exec().await?;
        }
        Ok(())
    }

    /// `orders` bỏ lần đặt `order`: trả mọi lượt của nó. Chưa lấy lượt nào thì để lại dấu cho lệnh lấy có thể tới sau.
    pub(crate) async fn release_uses(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            match lock_order(&transaction, order).await? {
                Some(row) if row.status == use_status::RELEASED => return Ok(()),
                Some(row) => {
                    let placed = row.placed;
                    self.bring(&transaction, &row, use_status::RELEASED, placed).await?;
                }
                None => {
                    // Có lượt mà không có dòng đơn: đơn đã sang khách khác khi tách, và có thể đã thành ở đó. Để nguyên (thà đếm dư); gộp về thì khớp theo đơn.
                    let uses = transaction.find::<Use>().filter(Use::ORDER_ID.eq(order));
                    let mark = transaction.find::<UsedOrder>();
                    let mark = mark.filter(UsedOrder::ID.eq(mark_id(order)));
                    if uses.exists().await? || mark.exists().await? {
                        return Ok(());
                    }
                    let now = Timestamp::now();
                    let mark = UsedOrder {
                        id: mark_id(order),
                        tenant_id: TenantKey::new(tenant.id()),
                        org_id: scope::root(tenant),
                        customer_id: None,
                        user_id: None,
                        currency: String::new(),
                        total_minor: 0,
                        discount_minor: 0,
                        status: use_status::RELEASED.to_owned(),
                        placed: false,
                        taken_at: None,
                        created_at: now,
                        updated_at: now,
                    };
                    transaction.insert(mark).exec().await?;
                }
            }
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đưa đơn `row` (đã khoá) và mọi lượt của nó ở khách này về `status`, và sửa các con số đếm theo.
    async fn bring(
        &self,
        transaction: &TenantTx,
        row: &UsedOrder,
        status: &str,
        placed: bool,
    ) -> Result<(), Error> {
        let find = transaction.find::<Use>().filter(Use::ORDER_ID.eq(row.id));
        let find = find.filter(Use::STATUS.ne(status.to_owned()));
        let uses = find.order_asc(Use::PROGRAM_ID).all().await?;
        let counts = |status: &str| i64::from(status != use_status::RELEASED);
        let moved: Vec<(&Use, i64)> = uses
            .iter()
            .map(|one| (one, counts(status) - counts(&one.status)))
            .filter(|(_, change)| *change != 0)
            .collect();
        for (one, change) in &moved {
            let program = crate::service::lock_program(transaction, one.program_id).await?;
            let after = Program {
                used_count: program.used_count + change,
                used_minor: program.used_minor + change * one.amount_minor,
                ..program
            };
            set_counts(transaction, &floored(after)).await?;
        }
        let mut codes: Vec<(Uuid, i64)> =
            moved.iter().filter_map(|(one, change)| Some((one.code_id?, *change))).collect();
        codes.sort_unstable();
        for (id, change) in codes {
            let find = transaction.find::<Code>().filter(Code::ID.eq(id)).for_update();
            let Some(code) = find.one().await? else { continue };
            let count = (code.used_count + change).max(0);
            let update = transaction.update::<Code>().set(Code::USED_COUNT, count);
            update.filter(Code::ID.eq(id)).exec().await?;
        }
        let now = Timestamp::now();
        let update = transaction.update::<Use>();
        let update = update.set(Use::STATUS, status.to_owned()).set(Use::UPDATED_AT, now);
        let ids: Vec<Uuid> = uses.iter().map(|one| one.id).collect();
        update.filter(Use::ID.is_in(ids)).exec().await?;
        let update = transaction.update::<UsedOrder>();
        let update = update
            .set(UsedOrder::STATUS, status.to_owned())
            .set(UsedOrder::PLACED, placed)
            .set(UsedOrder::UPDATED_AT, now);
        update.filter(UsedOrder::ID.eq(row.id)).exec().await.map(drop)
    }

    /// Khớp sổ với đơn `order` như `orders` đang nói. Chỉ đi tới: chưa thành → đã thành → đã giao, hay → đã huỷ; thông tin cũ tới muộn không kéo lùi được.
    async fn settle(&self, tenant: &TenantContext, order: &OrderInfo) -> Result<(), Error> {
        let (id, status) = (order.id, status_of(order));
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let Some(row) = lock_order(&transaction, id).await? else { return Ok(()) };
            // Đã là đơn mà đã huỷ hay đã giao: không trạng thái nào trước đó quay lại được.
            let final_already = row.placed && row.status == use_status::RELEASED;
            let back = row.placed && row.status == use_status::USED && status == use_status::HELD;
            // Dấu trả của một lần đặt chưa từng lấy lượt: không có gì để khớp.
            if final_already || back || row.taken_at.is_none() {
                return Ok(());
            }
            if row.placed && row.status == status {
                return Ok(());
            }
            if row.status == use_status::RELEASED {
                // Đơn thành thật mà lượt đã bị trả: đơn đang có khoản giảm đó nên phải đếm, dù vượt giới hạn.
                tracing::warn!(order = %id, "the uses of an order had been given back too early and count again");
            }
            self.bring(&transaction, &row, status, true).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Một event nói đơn `id` vừa đổi.
    pub(crate) async fn order_changed(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        // Đa số đơn không có khuyến mại: không hỏi gì thêm.
        if !read.find::<UsedOrder>().filter(UsedOrder::ID.eq(id)).exists().await? {
            return Ok(());
        }
        for order in self.orders.orders(tenant, &[id]).await? {
            self.settle(tenant, &order).await?;
        }
        Ok(())
    }

    /// Hỏi `orders` về các đơn sổ này còn ghi là đang giữ lượt. `all`: mọi đơn chưa giao; không thì chỉ các lần đặt chưa thành đã lâu.
    pub(crate) async fn check_orders(
        &self,
        tenant: &TenantContext,
        all: bool,
    ) -> Result<(), Error> {
        let old = Timestamp::now() - LOST;
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<UsedOrder>().filter(UsedOrder::ID.gt(after));
            let mut find = find.filter(UsedOrder::STATUS.eq(use_status::HELD.to_owned()));
            if !all {
                find = find.filter(UsedOrder::PLACED.eq(false));
                find = find.filter(UsedOrder::CREATED_AT.lte(old));
            }
            let rows = find.order_asc(UsedOrder::ID).limit(ASKED).all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
            let known = self.orders.orders(tenant, &ids).await?;
            let found: BTreeSet<Uuid> = known.iter().map(|order| order.id).collect();
            for order in &known {
                later(self.settle(tenant, order).await, order.id);
            }
            let lost =
                |row: &&UsedOrder| !row.placed && row.created_at <= old && !found.contains(&row.id);
            for row in rows.iter().filter(lost) {
                later(self.release_uses(tenant, row.id).await, row.id);
            }
        }
    }

    /// Lượt nào nói khác đơn của nó thì theo đơn. Chỉ xảy ra khi hai bên từng ở hai khách khác nhau (tách rồi gộp lại) mà đơn đổi trong lúc đó.
    pub(crate) async fn align_uses(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Use>().filter(Use::STATUS.eq(use_status::HELD.to_owned()));
            let find = find.filter(Use::ID.gt(after)).order_asc(Use::ID).limit(ASKED);
            let rows = find.all().await?;
            let Some(last) = rows.last() else { return Ok(()) };
            after = last.id;
            let find = read.find::<UsedOrder>();
            let find = find.filter(UsedOrder::ID.is_in(rows.iter().map(|one| one.order_id)));
            let find = find.filter(UsedOrder::STATUS.ne(use_status::HELD.to_owned()));
            for (id,) in find.select((UsedOrder::ID,)).all().await? {
                let work = move || async move {
                    let transaction = tenant.db().begin_write().await?;
                    let Some(row) = lock_order(&transaction, id).await? else { return Ok(()) };
                    let (status, placed) = (row.status.clone(), row.placed);
                    self.bring(&transaction, &row, &status, placed).await?;
                    transaction.commit().await
                };
                later(tenant.db().write_with_retry(work).await, id);
            }
        }
    }

    /// Bỏ các dấu "đã trả trước khi lấy" đã cũ.
    pub(crate) async fn drop_marks(&self, tenant: &TenantContext) -> Result<(), Error> {
        let transaction = tenant.db().begin_write().await?;
        let delete = transaction.delete::<UsedOrder>().filter(UsedOrder::TAKEN_AT.is_null());
        let delete = delete.filter(UsedOrder::STATUS.eq(use_status::RELEASED.to_owned()));
        delete.filter(UsedOrder::CREATED_AT.lte(Timestamp::now() - MARK_KEPT)).exec().await?;
        transaction.commit().await
    }

    /// Doanh thu của các đơn dùng chương trình `program`: cả đơn, sau mọi khoản giảm.
    pub(crate) async fn revenue_of(
        &self,
        tenant: &TenantContext,
        program: Uuid,
    ) -> Result<i64, Error> {
        let read = tenant.db().read();
        let orders = read.sub(Use::ORDER_ID).filter(Use::PROGRAM_ID.eq(program));
        let orders = orders.filter(counted());
        let find = read.find::<UsedOrder>().filter(UsedOrder::ID.in_sub(orders));
        let find = find.filter(UsedOrder::STATUS.ne(use_status::RELEASED.to_owned()));
        let rows = find.select((sum::<UsedOrder>(UsedOrder::TOTAL_MINOR),)).all().await?;
        Ok(rows.first().map_or(0, |(total,)| *total))
    }
}

async fn set_counts(transaction: &TenantTx, after: &Program) -> Result<(), Error> {
    // Không đổi `updated_at`: xem `take_codes`.
    let update = transaction.update::<Program>();
    let update = update
        .set(Program::USED_COUNT, after.used_count)
        .set(Program::USED_MINOR, after.used_minor);
    update.filter(Program::ID.eq(after.id)).exec().await.map(drop)
}

/// Số đếm không xuống dưới 0. Tới đó là lỗi của module này; báo, nhưng không để nó chặn việc huỷ một đơn.
fn floored(program: Program) -> Program {
    if program.used_count < 0 || program.used_minor < 0 {
        tracing::error!(program = %program.id, "a promotion had more uses given back than taken");
    }
    Program {
        used_count: program.used_count.max(0),
        used_minor: program.used_minor.max(0),
        ..program
    }
}

/// Một đơn hỏng không chặn các đơn khác: ghi log, lượt sau làm lại.
fn later(result: Result<(), Error>, order: Uuid) {
    if let Err(error) = result {
        tracing::warn!(code = error.code(), %order, "the uses of an order are checked again later");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_khoan_giam_doc_lai_duoc() {
        let (program, code) = (Uuid::from_u128(7), Uuid::from_u128(9));
        for code in [None, Some(code)] {
            let name = reference(program, code);
            assert!(name.len() <= 100);
            assert_eq!(from_reference(&name), Some((program, code)));
            assert_eq!(crate::api::program_of(&name), Some(program));
        }
        for raw in ["", "x", ":", &format!("{program}:"), &format!("{program}:x")] {
            assert_eq!(from_reference(raw), None, "{raw}");
        }
    }
}
