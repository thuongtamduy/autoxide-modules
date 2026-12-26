//! Đơn và kho. `inventory` có transaction của riêng nó, nên mỗi việc với kho đi ba bước: ghi Ý ĐỊNH vào đơn (`Order::stock` = `to_…`, cùng transaction với
//! thay đổi của đơn) → gọi `inventory` → ghi kết quả, chỉ khi ý định vẫn còn đúng thứ đã đọc. Đứt ở đâu thì gọi lại từ đó: `inventory` nhận cùng một khoá bao
//! nhiêu lần cũng ra một kết quả. Job đối soát (`jobs.rs`) gọi lại mọi ý định còn dở.
//!
//! Đơn là bên quyết: `inventory` tự nhả hàng quá hạn chỉ là lưới an toàn, đặt muộn hơn hạn của đơn [`SLACK`]. Lần giữ nào cũng có hạn, kể cả của đơn không có hạn ([`KEPT`]): đơn sang khách thuê khác
//! mà kho ở lại thì không ai còn nhả được, hàng phải tự về.

use std::collections::BTreeMap;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::tenancy::{OrgId, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use inventory::api::{
    Held, Hold, HoldKey, HoldRequest, HoldStatus, Quantity, ReturnRequest, Shortage, StockQuery,
};
use uuid::Uuid;

use crate::entity::{Order, Part, Return, ReturnLine, status, stock};
use crate::errors::{goods_not_held, order_not_found};
use crate::history::Action;
use crate::pricing::stocked;
use crate::service::{OrderService, Who, lock_order, next_version};

const MODULE: &str = "orders";
/// Kho giữ lâu hơn hạn của đơn chừng này: đơn luôn hết hạn trước, và là bên nhả.
pub(crate) const SLACK: Duration = Duration::from_hours(1);
/// Đơn không có hạn thì kho giữ chừng này, và lượt đầu ngày gia hạn khi đã qua [`RENEW`].
const KEPT: Duration = Duration::from_days(30);
pub(crate) const RENEW: Duration = Duration::from_days(7);
/// Số lần giữ cũ xem lại trước khi giữ lần mới.
const OLD_HOLDS: i32 = 20;
/// Số bước nối tiếp nhiều nhất trong một lần làm (giữ lại bằng khoá mới, rồi gia hạn…).
const STEPS: usize = 6;

/// Khoá giữ hàng của lần `attempt`.
pub(crate) fn hold_id(order: Uuid, attempt: i32) -> String {
    format!("{order}:{attempt}")
}

/// Kho giữ tới lúc nào khi đơn hết hạn lúc `expires_at`.
fn held_until(expires_at: Option<Timestamp>) -> Timestamp {
    let now = Timestamp::now();
    // Hạn của đơn vừa qua: vẫn là một thời điểm sắp tới, để lệnh giữ không bị từ chối.
    expires_at.map_or(now + KEPT, |at| (at + SLACK).max(now + Duration::from_mins(1)))
}

/// Giữ xong thì còn việc gì: đơn không có hạn thì phải nới hạn của lần giữ.
pub(crate) fn after_hold(order: &Order) -> &'static str {
    if order.expires_at.is_some() { stock::HELD } else { stock::TO_KEEP }
}

fn quantities(goods: &BTreeMap<Uuid, i64>) -> Vec<Quantity> {
    goods
        .iter()
        .map(|(variant_id, quantity)| Quantity { variant_id: *variant_id, quantity: *quantity })
        .collect()
}

/// Lỗi 409 nêu từng biến thể thiếu.
pub(crate) fn short(missing: &[Shortage]) -> Error {
    let error = Error::conflict(
        "orders.not_enough_stock",
        "There is not enough stock; `errors` names each variant that is short.",
    );
    missing.iter().fold(error, |error, one| {
        error.with_field(
            FieldError::new(one.variant_id.to_string(), "short", "only {available} can be sold")
                .with_param("available", one.available),
        )
    })
}

impl OrderService {
    pub(crate) async fn read_order(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Option<Order>, Error> {
        tenant.db().read_latest().find::<Order>().filter(Order::ID.eq(id)).one().await
    }

    /// Hàng của đơn phải lấy từ kho.
    pub(crate) async fn goods_of(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<BTreeMap<Uuid, i64>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Part>().filter(Part::ORDER_ID.eq(order));
        let parts = find.order_asc(Part::POSITION).all().await?;
        Ok(stocked(parts.iter().map(|part| (part.kind.as_str(), part.variant_id, part.quantity))))
    }

    /// Đổi `stock` của đơn từ đúng thứ đã đọc ở `seen` sang `to`; `false`: đơn đã đi tiếp. Không đổi phiên bản của đơn: người ta không sửa cột này.
    pub(crate) async fn stock_moved(
        &self,
        tenant: &TenantContext,
        seen: &Order,
        to: &str,
        attempt: i32,
    ) -> Result<bool, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>();
            // Cùng việc, lần giữ khác: giữ mốc lúc việc bắt đầu, vì đó là lúc người ta bấm giao (`finish_shipping`).
            let at = if to == seen.stock {
                seen.stock_at + Duration::from_micros(1)
            } else {
                next_version(seen.stock_at)
            };
            let update = update
                .set(Order::STOCK, to.to_owned())
                .set(Order::HOLD_ATTEMPT, attempt)
                .set(Order::STOCK_AT, at)
                .filter(Order::ID.eq(seen.id))
                .filter(Order::STOCK.eq(seen.stock.clone()))
                // Cùng ý định mà ghi lại sau (đổi hạn hai lần liền) thì lần này đã làm theo hạn cũ: phải làm nữa.
                .filter(Order::STOCK_AT.eq(seen.stock_at));
            let changed = update.exec().await?;
            transaction.commit().await?;
            Ok(changed == 1)
        };
        tenant.db().write_with_retry(work).await
    }

    /// Giữ hàng của `order` ở lần hiện tại của nó. `Ok(true)`: giữ đúng tới hạn của đơn; `false`: lần giữ có sẵn từ trước mang hạn khác, phải gia hạn. `Err(thiếu)`: chưa giữ gì.
    pub(crate) async fn hold(
        &self,
        tenant: &TenantContext,
        who: &Who,
        order: &Order,
    ) -> Result<Result<bool, Vec<Shortage>>, Error> {
        let goods = self.goods_of(tenant, order.id).await?;
        let lines = quantities(&goods);
        self.let_go_old(tenant, who, order).await;
        let key = hold_id(order.id, order.hold_attempt);
        // Đơn không có hạn thì lần giữ mới bắt đầu bằng hạn ngắn (bước sau mới nới): đứt đúng lúc này, hay đơn vừa bị huỷ, thì hàng tự về.
        let no_end = || Timestamp::now() + SLACK;
        let until = order.expires_at.map_or_else(no_end, |at| held_until(Some(at)));
        let key = HoldKey::new(MODULE, &key);
        let request = HoldRequest::new(key, OrgId::from_uuid(order.org_id), &lines).until(until);
        let mut held = self.inventory.hold(tenant, who.actor, request).await?;
        if let Held::Held(hold) = &held
            && hold.status == HoldStatus::Held
            && !self.covers(tenant, order.org_id, hold, goods).await?
        {
            // Chỉ còn một phần: nhả, rồi khoá này trả lời là đã đóng và bên gọi giữ lại bằng khoá mới.
            self.let_go(tenant, who, order.id, order.hold_attempt).await?;
            held = self.inventory.hold(tenant, who.actor, request).await?;
        }
        Ok(match held {
            Held::Held(hold) => Ok(hold.until == Some(until)),
            Held::Short(short) => Err(short),
        })
    }

    /// Làm mọi việc với kho còn dở của đơn `id`, tới khi hết hay cần người quyết. Gọi bao nhiêu lần cũng được.
    pub(crate) async fn settle_stock(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<(), Error> {
        for _ in 0..STEPS {
            let Some(order) = self.read_order(tenant, id).await? else { return Ok(()) };
            if order.status == status::PLACING {
                return Ok(());
            }
            let attempt = order.hold_attempt;
            let key = hold_id(id, attempt);
            let key = HoldKey::new(MODULE, &key);
            match order.stock.as_str() {
                stock::TO_KEEP => {
                    let until = held_until(order.expires_at);
                    match self.inventory.keep(tenant, who.actor, key, Some(until)).await {
                        Ok(hold) if !self.covers_order(tenant, &order, &hold).await? => {
                            self.let_go(tenant, who, id, attempt).await?;
                            self.stock_moved(tenant, &order, stock::TO_HOLD, attempt + 1).await?;
                        }
                        Ok(_) => {
                            if !self.stock_moved(tenant, &order, stock::HELD, attempt).await? {
                                // Hạn vừa đổi trong lúc gia hạn: lệnh này có thể tới kho SAU lệnh mang hạn mới và ghi đè nó.
                                self.keep_as_now(tenant, who, id, attempt, order.expires_at)
                                    .await?;
                            }
                        }
                        // Kho đã tự nhả trước khi đơn kịp gia hạn: giữ lại bằng khoá mới.
                        Err(error) if is_gone(&error) => {
                            // Lần giữ đã TRỪ kho: một lệnh giao cùng lúc đã xuất hàng của đơn này. Làm nốt việc giao, không giữ thêm.
                            if self.went_out(tenant, &order).await? {
                                self.stock_moved(tenant, &order, stock::TO_COMMIT, attempt).await?;
                                continue;
                            }
                            self.stock_moved(tenant, &order, stock::TO_HOLD, attempt + 1).await?;
                        }
                        Err(error) => return Err(error),
                    }
                }
                stock::TO_HOLD => match self.hold(tenant, who, &order).await {
                    Ok(Ok(exact)) => {
                        let next = if exact { after_hold(&order) } else { stock::TO_KEEP };
                        if !self.stock_moved(tenant, &order, next, attempt).await? {
                            self.drop_orphan(tenant, who, id, attempt).await?;
                        }
                    }
                    Ok(Err(_)) => return self.mark_short(tenant, who, &order).await,
                    Err(error) if is_unknown(&error) => {
                        return self.mark_short(tenant, who, &order).await;
                    }
                    Err(error) if is_gone(&error) => {
                        self.stock_moved(tenant, &order, stock::TO_HOLD, attempt + 1).await?;
                    }
                    Err(error) => return Err(error),
                },
                stock::TO_RELEASE => {
                    self.let_go_old(tenant, who, &order).await;
                    let now = match self.let_go(tenant, who, id, attempt).await {
                        Ok(()) => stock::RELEASED,
                        // Lệnh giao vừa trừ kho đúng lúc đơn bị huỷ: hàng chưa đi đâu, nhập lại.
                        Err(error) if error.code() == "inventory.hold_committed" => {
                            stock::TO_TAKE_BACK
                        }
                        Err(error) => return Err(error),
                    };
                    self.stock_moved(tenant, &order, now, attempt).await?;
                }
                stock::TO_COMMIT => {
                    return self.finish_shipping(tenant, who, id).await.map(drop);
                }
                stock::TO_TAKE_BACK => {
                    let lines = quantities(&self.goods_of(tenant, id).await?);
                    let back = format!("{id}:undelivered");
                    let request = ReturnRequest::new(&back, key, &lines);
                    let now = match self.inventory.take_back(tenant, who.actor, request).await {
                        Ok(_) => stock::TAKEN_BACK,
                        // Kho đã xuất hàng không còn ở khách này: hàng về thì nhân viên nhập kho bằng tay, như khi chọn không nhập lại.
                        Err(error) if is_not_here(&error) => {
                            tracing::warn!(order = %id, "goods that came back have no warehouse here");
                            stock::COMMITTED
                        }
                        Err(error) => return Err(error),
                    };
                    self.stock_moved(tenant, &order, now, attempt).await?;
                }
                _ => return Ok(()),
            }
        }
        // Mỗi bước đều bị lệnh khác chen vào: job đối soát làm tiếp.
        Ok(())
    }

    /// Kho đang giữ theo hạn đơn `applied` vì lệnh của ta: đưa nó về hạn mà đơn ghi LÚC NÀY, tới khi hai bên khớp. Mọi lệnh đổi hạn đều ghi đơn trước rồi mới gọi kho, nên ai gọi kho sau cùng
    /// cũng đọc thấy hạn mới nhất.
    async fn keep_as_now(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
        attempt: i32,
        mut applied: Option<Timestamp>,
    ) -> Result<(), Error> {
        for _ in 0..STEPS {
            let Some(now) = self.read_order(tenant, id).await? else { return Ok(()) };
            // Còn `to_keep` thì vòng lặp của lệnh gọi làm tiếp; đã nhả hay đã trừ thì hạn không còn nghĩa gì.
            if now.stock != stock::HELD || now.hold_attempt != attempt {
                return Ok(());
            }
            if now.expires_at == applied {
                return Ok(());
            }
            let (key, until) = (hold_id(id, attempt), Some(held_until(now.expires_at)));
            match self.inventory.keep(tenant, who.actor, HoldKey::new(MODULE, &key), until).await {
                Err(error) if !is_gone(&error) => return Err(error),
                _ => applied = now.expires_at,
            }
        }
        Ok(())
    }

    /// Đơn đổi trong lúc đang giữ hàng cho nó. Còn dùng lần giữ `attempt` thì để yên; không thì nhả, vì lệnh huỷ đã chạy trước khi có gì để nhả.
    async fn drop_orphan(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
        attempt: i32,
    ) -> Result<(), Error> {
        let order = self.read_order(tenant, id).await?;
        let used = order.is_some_and(|order| {
            order.hold_attempt == attempt
                && ![stock::RELEASED, stock::TO_RELEASE].contains(&order.stock.as_str())
        });
        if used { Ok(()) } else { self.let_go(tenant, who, id, attempt).await }
    }

    /// Nhả các lần giữ trước lần hiện tại: chúng có thể còn sống ở kho vừa gộp về, và khi đó đơn giữ hai lần, hay tự chắn hàng của mình. Nhả hỏng thì kho tự nhả khi hết hạn;
    /// không để nó chặn cả đơn.
    async fn let_go_old(&self, tenant: &TenantContext, who: &Who, order: &Order) {
        for old in (order.hold_attempt - OLD_HOLDS).max(1)..order.hold_attempt {
            if let Err(error) = self.let_go(tenant, who, order.id, old).await {
                tracing::warn!(code = error.code(), order = %order.id, "an old hold of an order is let go later");
            }
        }
    }

    /// Kho đã xuất hàng theo lần giữ hiện tại của đơn.
    pub(crate) async fn went_out(
        &self,
        tenant: &TenantContext,
        order: &Order,
    ) -> Result<bool, Error> {
        let key = hold_id(order.id, order.hold_attempt);
        let hold = self.inventory.find_hold(tenant, HoldKey::new(MODULE, &key)).await?;
        Ok(hold.is_some_and(|hold| hold.status == HoldStatus::Committed))
    }

    async fn covers_order(
        &self,
        tenant: &TenantContext,
        order: &Order,
        hold: &Hold,
    ) -> Result<bool, Error> {
        self.covers(tenant, order.org_id, hold, self.goods_of(tenant, order.id).await?).await
    }

    /// Lần giữ còn đủ hàng của đơn không. Giữ ở hai kho mà nhánh tách đi mang theo một kho thì mỗi bên chỉ còn phần của kho mình. Hàng đã đổi thành loại không cần kho thì không
    /// có dòng nào, và không phải là thiếu.
    async fn covers(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        hold: &Hold,
        mut goods: BTreeMap<Uuid, i64>,
    ) -> Result<bool, Error> {
        goods.retain(|variant, wanted| {
            let lines = hold.lines.iter().filter(|line| line.variant_id == *variant);
            lines.map(|line| line.quantity).sum::<i64>() < *wanted
        });
        if goods.is_empty() {
            return Ok(true);
        }
        let ids: Vec<Uuid> = goods.keys().copied().collect();
        let query = StockQuery::new(OrgId::from_uuid(org), &ids);
        let known = self.inventory.availability(tenant, query).await?;
        goods.retain(|variant, _| {
            !known.iter().any(|one| one.variant_id == *variant && !one.tracked)
        });
        Ok(goods.is_empty())
    }

    /// Nhả lần giữ `attempt` của đơn `id`; không có gì để nhả cũng xong.
    pub(crate) async fn let_go(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
        attempt: i32,
    ) -> Result<(), Error> {
        let key = hold_id(id, attempt);
        match self.inventory.release(tenant, who.actor, HoldKey::new(MODULE, &key)).await {
            Err(error) if !is_gone(&error) => Err(error),
            _ => Ok(()),
        }
    }

    /// Không giữ được hàng cho một đơn đã nhận: báo cửa hàng quyết (nhập thêm, đổi, hay huỷ).
    pub(crate) async fn mark_short(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Order,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let before = lock_order(&transaction, seen.id).await?;
            if before.stock != seen.stock || before.hold_attempt != seen.hold_attempt {
                return Ok(());
            }
            let after = Order {
                stock: stock::SHORT.to_owned(),
                stock_at: next_version(before.stock_at),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            let update = transaction.update::<Order>();
            let update = update
                .set(Order::STOCK, after.stock.clone())
                .set(Order::STOCK_AT, after.stock_at)
                .set(Order::UPDATED_AT, after.updated_at);
            update.filter(Order::ID.eq(after.id)).exec().await?;
            let action = Action::StockShort;
            self.moved(&transaction, tenant, who, action, Some(&before), &after, None).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Trừ kho cho đơn đang ở `to_commit`. Lần giữ đã mất thì giữ lại bằng khoá mới rồi trừ. Trả đơn như nó đang lưu, sau khi trừ xong.
    pub(crate) async fn take_out(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Order, Error> {
        for _ in 0..STEPS {
            let order = self.read_order(tenant, id).await?.ok_or_else(order_not_found)?;
            if order.stock != stock::TO_COMMIT {
                return Ok(order);
            }
            let key = hold_id(id, order.hold_attempt);
            let hold = self.inventory.find_hold(tenant, HoldKey::new(MODULE, &key)).await?;
            if let Some(hold) = hold
                && hold.status == HoldStatus::Held
                && !self.covers_order(tenant, &order, &hold).await?
            {
                // Trừ kho một phần thì không gỡ lại được: nhả, vòng sau giữ lại cho đủ.
                self.let_go(tenant, who, id, order.hold_attempt).await?;
            }
            match self.inventory.commit(tenant, who.actor, HoldKey::new(MODULE, &key)).await {
                Ok(_) => return Ok(order),
                Err(error) if is_gone(&error) => {
                    let mut next = order.clone();
                    // Chỉ khoá đã ĐÓNG mới cần khoá khác. Khoá chưa có gì là của lệnh bấm cùng lúc vừa chuyển sang mà chưa kịp giữ: nhảy tiếp thì đơn có hai lần giữ.
                    if error.code() == "inventory.hold_closed" {
                        next.hold_attempt += 1;
                        let same = stock::TO_COMMIT;
                        if !self.stock_moved(tenant, &order, same, next.hold_attempt).await? {
                            continue;
                        }
                    }
                    match self.hold(tenant, who, &next).await {
                        Ok(Ok(_)) => {}
                        Ok(Err(missing)) => return Err(short(&missing)),
                        Err(error) if is_unknown(&error) => return Err(goods_not_held()),
                        Err(error) => return Err(error),
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Err(crate::errors::being_shipped())
    }

    /// Nhập lại kho hàng của một lần trả đã nhận.
    pub(crate) async fn restock(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<(), Error> {
        let read = tenant.db().read_latest();
        let Some(row) = read.find::<Return>().filter(Return::ID.eq(id)).one().await? else {
            return Ok(());
        };
        if row.stock != stock::TO_TAKE_BACK {
            return Ok(());
        }
        let Some(order) = self.read_order(tenant, row.order_id).await? else { return Ok(()) };
        let find = read.find::<ReturnLine>().filter(ReturnLine::RETURN_ID.eq(id));
        let lines =
            find.filter(ReturnLine::RESTOCK.eq(true)).order_asc(ReturnLine::ID).all().await?;
        let find = read.find::<Part>();
        let parts =
            find.filter(Part::ID.is_in(lines.iter().map(|line| line.part_id))).all().await?;
        let of = |line: &ReturnLine| parts.iter().find(|part| part.id == line.part_id);
        let goods = lines.iter().filter_map(|line| Some((of(line)?, line.quantity)));
        let mut now = stock::TAKEN_BACK;
        let goods =
            stocked(goods.map(|(part, count)| (part.kind.as_str(), part.variant_id, count)));
        if !goods.is_empty() {
            let (key, back) = (hold_id(order.id, order.hold_attempt), format!("return:{id}"));
            let lines = quantities(&goods);
            let request = ReturnRequest::new(&back, HoldKey::new(MODULE, &key), &lines);
            match self.inventory.take_back(tenant, who.actor, request).await {
                Ok(_) => {}
                // Như ở `settle_stock`: kho không còn ở khách này.
                Err(error) if is_not_here(&error) => {
                    tracing::warn!(%id, "returned goods have no warehouse here");
                    now = stock::NONE;
                }
                Err(error) => return Err(error),
            }
        }
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Return>();
            let update = update
                .set(Return::STOCK, now.to_owned())
                .set(Return::STOCK_AT, Timestamp::now())
                .filter(Return::ID.eq(id))
                .filter(Return::STOCK.eq(stock::TO_TAKE_BACK.to_owned()));
            update.exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }
}

/// Hàng của đơn không còn trong danh mục của khách này (nhánh đã tách, hàng ở lại): không bao giờ giữ được, chứ không phải lỗi tạm.
fn is_unknown(error: &Error) -> bool {
    error.code() == "inventory.variant_not_found"
}

/// Kho đã xuất hàng không ở khách này: cả lần giữ, hay một phần của nó, ở lại khách cũ lúc tách.
fn is_not_here(error: &Error) -> bool {
    is_gone(error) || error.code() == "inventory.returned_too_much"
}

/// Lần giữ này không còn: chưa từng có, đã nhả, đã hết hạn.
pub(crate) fn is_gone(error: &Error) -> bool {
    matches!(error.code(), "inventory.hold_closed" | "inventory.hold_not_found")
}
