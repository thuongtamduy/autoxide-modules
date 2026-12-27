//! Đặt hàng, đúng một lần cho mỗi khoá. Ba bước, vì `inventory` không cùng transaction với đơn được:
//!
//! 1. ghi đơn ở trạng thái `placing` kèm khoá giữ hàng (chưa là đơn: không danh sách nào thấy, chưa có số);
//! 2. giữ hàng bằng khoá đó;
//! 3. thành đơn thật: cấp số, bỏ hàng khỏi giỏ, ghi lịch sử, phát event, xếp giờ hết hạn, trong một transaction.
//!
//! Đứt ở đâu thì gọi lại cùng khoá là làm tiếp từ đó. Không ai gọi lại thì sau [`ABANDONED`] job đối soát bỏ lần đặt: người mua đã không nhận được câu trả lời
//! nào, nên không được tự thành đơn sau lưng họ. Thiếu hàng thì lần đặt bị xoá sạch, giỏ còn nguyên.

use autoxide_kernel::db::{Queries as _, TenantKey, TenantTx, is_unique_violation};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{OrgId, OrgTree, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use uuid::Uuid;

use crate::api::{AppliedDiscount, DiscountUse};
use crate::entity::{
    Cart, CartLine, Line, Order, OrderDiscount, Part, delivery_status, line_kind, method, status,
    stock,
};
use crate::errors::{cart_changed, cart_empty, order_not_found};
use crate::history::Action;
use crate::pricing::stocked;
use crate::purchase::{OFFER, Purchase};
use crate::service::{OrderService, Who, next_version};
use crate::stock::{Kept, after_hold, short};
use crate::totals::{self, PartTotal, Sums};
use crate::{balance, jobs, numbers};

/// Lần đặt dở quá chừng này mà không ai gọi lại thì bỏ.
pub(crate) const ABANDONED: Duration = Duration::from_mins(10);
/// Mục đích của khoá dẫn xuất ra mã bí mật mở đơn.
const ACCESS_PURPOSE: &str = "orders.guest_access";
/// Số biến thể tối đa một lần giữ hàng (`inventory::api::MAX_LINES`).
const STOCKED_MAX: usize = inventory::api::MAX_LINES;

/// Thứ của một lần đặt mà [`Purchase`] không biết.
#[derive(Debug, Clone)]
pub(crate) struct Ticket {
    pub org_id: Uuid,
    pub channel: &'static str,
    pub user_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub cart_id: Option<Uuid>,
    /// Ai đặt khoá: `user:…`, `cart:…`, `staff:…`. Khoá của người này không đụng, không dò được khoá của người khác.
    pub space: String,
    pub key: String,
    /// Băm của thứ đã xin.
    pub asked: String,
    pub staff_note: Option<String>,
}

/// Đơn vừa đặt (hay đã đặt từ trước bằng cùng khoá).
#[derive(Debug, Clone)]
pub(crate) struct Placed {
    pub order: Order,
    /// Mã mở đơn của người không có tài khoản.
    pub secret: Option<String>,
}

enum Step {
    Done(Box<Order>),
    /// Lần đặt cũ đã bỏ: đặt lại từ đầu.
    Again,
}

fn key_reused() -> Error {
    Error::conflict(
        "orders.checkout_key_reused",
        "This `checkout_key` already placed another order. Use a new key for a new order.",
    )
}

fn interrupted() -> Error {
    Error::conflict(
        "orders.checkout_interrupted",
        "The order could not be finished. Nothing was ordered: send it again.",
    )
}

impl OrderService {
    /// Mã bí mật mở đơn `id`: 256 bit dẫn xuất từ khoá của máy chủ, tính lại được nên lệnh đặt gọi lại trả đúng mã cũ; database chỉ giữ băm.
    async fn access_secret(&self, tenant: &TenantContext, id: Uuid) -> Result<String, Error> {
        let key = self.secret.derive_for(tenant.id(), ACCESS_PURPOSE).await?;
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(Error::internal)?;
        mac.update(id.as_bytes());
        Ok(mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect())
    }

    /// Mã mở đơn `order`, nếu đơn mở bằng mã. Khoá của máy chủ đã đổi thì mã cũ không dựng lại được: `None`.
    pub(crate) async fn secret_of(
        &self,
        tenant: &TenantContext,
        order: &Order,
    ) -> Result<Option<String>, Error> {
        let Some(hash) = &order.access_hash else { return Ok(None) };
        let secret = self.access_secret(tenant, order.id).await?;
        Ok(Some(secret).filter(|secret| sha256(secret) == *hash))
    }

    /// Cho mở đơn bằng số và mã, như đơn của khách vãng lai: tài khoản `user` của đơn không có ở khách này (nhánh đã tách, tài khoản ở lại).
    pub(crate) async fn open_by_secret(
        &self,
        tenant: &TenantContext,
        order: &Order,
        user: Uuid,
    ) -> Result<Order, Error> {
        let hash = &sha256(&self.access_secret(tenant, order.id).await?);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>().set(Order::ACCESS_HASH, Some(hash.clone()));
            let update = update.filter(Order::ID.eq(order.id));
            // Đơn đã gỡ tài khoản (họ đòi xoá dữ liệu) thì không mở lại.
            let update = update.filter(Order::USER_ID.eq(Some(user)));
            update.filter(Order::ACCESS_HASH.is_null()).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        self.read_order(tenant, order.id).await?.ok_or_else(crate::errors::order_not_found)
    }

    /// Đặt một đơn. `make` dựng lần mua (hỏi giá, kiểm mọi thứ); chỉ gọi khi khoá này chưa có gì.
    pub(crate) async fn place_order<F>(
        &self,
        tenant: &TenantContext,
        who: &Who,
        ticket: &Ticket,
        mut make: impl FnMut() -> F,
    ) -> Result<Placed, Error>
    where
        F: Future<Output = Result<Purchase, Error>> + Send,
    {
        for _ in 0..4 {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>();
            let find = find
                .filter(Order::CHECKOUT_SPACE.eq(ticket.space.clone()))
                .filter(Order::CHECKOUT_KEY.eq(ticket.key.clone()));
            let step = match find.one().await? {
                Some(known) if known.asked != ticket.asked => return Err(key_reused()),
                Some(known) if known.status != status::PLACING => Step::Done(Box::new(known)),
                Some(known) if known.stock == stock::TO_RELEASE => {
                    self.discard(tenant, who, known.id).await?;
                    Step::Again
                }
                Some(known) => self.resume(tenant, who, known).await?,
                None => {
                    let purchase = make().await?;
                    match self.write_placing(tenant, ticket, who, &purchase).await {
                        Ok(order) => self.resume(tenant, who, order).await?,
                        // Lệnh cùng khoá vừa ghi trước: làm tiếp lần của nó.
                        Err(error) if is_unique_violation(&error) => Step::Again,
                        Err(error) => return Err(error),
                    }
                }
            };
            if let Step::Done(order) = step {
                self.settle_stock(tenant, who, order.id).await.unwrap_or_else(|error| {
                    // Đơn đã đặt xong; việc còn lại với kho thì job đối soát làm.
                    tracing::warn!(code = error.code(), "the stock of an order is settled later");
                });
                let secret = self.secret_of(tenant, &order).await?;
                return Ok(Placed { order: *order, secret });
            }
        }
        Err(interrupted())
    }

    /// Bước 1.
    async fn write_placing(
        &self,
        tenant: &TenantContext,
        ticket: &Ticket,
        who: &Who,
        purchase: &Purchase,
    ) -> Result<Order, Error> {
        let id = Uuid::now_v7();
        let access = match ticket.user_id {
            Some(_) => None,
            None => Some(sha256(&self.access_secret(tenant, id).await?)),
        };
        let rows = &rows(tenant, ticket, who, purchase, id, access)?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let org = OrgId::from_uuid(ticket.org_id);
            OrgTree::ensure_writable(&transaction, tenant.id(), org).await?;
            transaction.insert(rows.order.clone()).exec().await?;
            transaction.insert_many(rows.lines.clone()).exec().await?;
            transaction.insert_many(rows.parts.clone()).exec().await?;
            transaction.insert_many(rows.discounts.clone()).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(rows.order.clone())
    }

    /// Bước 2 và 3, từ một lần đặt đã ghi.
    async fn resume(&self, tenant: &TenantContext, who: &Who, order: Order) -> Result<Step, Error> {
        let taken = match self.take_discounts(tenant, &order).await {
            Ok(()) => self.open_points(tenant, &order).await,
            refused => refused,
        };
        if let Err(error) = taken {
            self.abandon(tenant, who, &order).await?;
            return Err(error);
        }
        if order.stock == stock::TO_HOLD {
            match self.hold(tenant, who, &order).await {
                Ok(Kept::Exact | Kept::Until) => {}
                Ok(Kept::Short(missing)) => {
                    self.abandon(tenant, who, &order).await?;
                    return Err(short(&missing));
                }
                // Lần giữ của lần đặt dở này đã tự hết hạn.
                Ok(Kept::Gone) => {
                    self.abandon(tenant, who, &order).await?;
                    return Ok(Step::Again);
                }
                Err(error) => {
                    // Lệnh cùng khoá vừa bỏ và xoá lần đặt này thì lỗi của kho (không có dòng nào để giữ) không nói lên điều gì.
                    let gone = self.read_order(tenant, order.id).await?.is_none();
                    self.abandon(tenant, who, &order).await?;
                    return Err(if gone { interrupted() } else { error });
                }
            }
        }
        match self.finish_placing(tenant, who, order.id).await {
            Err(error) if matches!(error.code(), "orders.cart_empty" | "orders.cart_changed") => {
                self.abandon(tenant, who, &order).await?;
                Err(error)
            }
            Err(error) => Err(error),
            Ok(Some(order)) => Ok(Step::Done(Box::new(order))),
            Ok(None) => {
                // Job đối soát vừa bỏ lần đặt này, có khi trước cả lúc giữ hàng xong.
                self.give_back(tenant, who, order.id, order.hold_attempt).await?;
                Err(interrupted())
            }
        }
    }

    /// Tính lượt dùng mã giảm giá cho đơn, từ thứ đã ghi: lệnh gọi lại phải hỏi đúng câu cũ.
    async fn take_discounts(&self, tenant: &TenantContext, order: &Order) -> Result<(), Error> {
        let Some(plug) = self.plugs.discounts() else { return Ok(()) };
        let read = tenant.db().read_latest();
        let find = read.find::<OrderDiscount>().filter(OrderDiscount::ORDER_ID.eq(order.id));
        let find = find.filter(OrderDiscount::SOURCE.eq(OFFER.to_owned()));
        let offers = find.order_asc(OrderDiscount::POSITION).all().await?;
        if offers.is_empty() {
            return Ok(());
        }
        let discounts: Vec<AppliedDiscount> = offers
            .into_iter()
            .map(|offer| AppliedDiscount {
                reference: offer.reference,
                code: offer.code,
                amount_minor: offer.amount_minor,
                base_minor: offer.base_minor,
                on_shipping: offer.on_shipping,
            })
            .collect();
        let uses = DiscountUse {
            org_id: OrgId::from_uuid(order.org_id),
            currency: balance::currency(order)?,
            customer_id: order.customer_id,
            user_id: order.user_id,
            total_minor: order.total_minor,
            discounts: &discounts,
        };
        plug.take(tenant, order.id, uses).await
    }

    /// Bước 3. `None`: lần đặt đã bị bỏ.
    async fn finish_placing(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<Option<Order>, Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let find = transaction.find::<Order>().filter(Order::ID.eq(id));
            let Some(before) = find.for_update().one().await? else { return Ok(None) };
            if before.status != status::PLACING {
                return Ok(Some(before));
            }
            if before.stock == stock::TO_RELEASE {
                return Ok(None);
            }
            let find = transaction.find::<Line>().filter(Line::ORDER_ID.eq(id));
            let lines = find.order_asc(Line::POSITION).all().await?;
            if let Some(cart) = before.cart_id {
                take_from_cart(&transaction, cart, &lines).await?;
            }
            let now = Timestamp::now();
            let number = numbers::next(&transaction, tenant, now).await?;
            let mut after = Order {
                status: status::PENDING.to_owned(),
                number: Some(number),
                // Khách này cấp số: khách đang giữ đơn có thể đã khác khách nhận lệnh đặt (nhánh vừa tách).
                number_space: tenant.id().as_uuid(),
                placed_at: Some(now),
                stock_at: next_version(before.stock_at),
                updated_at: next_version(before.updated_at),
                ..before.clone()
            };
            if before.stock == stock::TO_HOLD {
                after.stock = after_hold(&after).to_owned();
            }
            after.payment_status = balance::payment_status_of(&after)?.to_owned();
            let update = transaction.update::<Order>();
            let update = update
                .set(Order::STATUS, after.status.clone())
                .set(Order::PAYMENT_STATUS, after.payment_status.clone())
                .set(Order::NUMBER, after.number.clone())
                .set(Order::NUMBER_SPACE, after.number_space)
                .set(Order::PLACED_AT, after.placed_at)
                .set(Order::STOCK, after.stock.clone())
                .set(Order::STOCK_AT, after.stock_at)
                .set(Order::UPDATED_AT, after.updated_at);
            update.filter(Order::ID.eq(id)).exec().await?;
            self.moved(&transaction, tenant, who, Action::Placed, None, &after, None).await?;
            jobs::plan_expiry(&self.jobs, &transaction, tenant, after.expires_at).await?;
            transaction.commit().await?;
            Ok(Some(after))
        };
        tenant.db().write_with_retry(work).await
    }

    /// Bỏ lần đặt `seen`: đánh dấu trước, nhả hàng và mã giảm giá, rồi mới xoá dòng. Đứt giữa chừng thì dấu còn đó cho lần sau.
    pub(crate) async fn abandon(
        &self,
        tenant: &TenantContext,
        who: &Who,
        seen: &Order,
    ) -> Result<(), Error> {
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>();
            let update = update
                .set(Order::STOCK, stock::TO_RELEASE.to_owned())
                .set(Order::STOCK_AT, next_version(seen.stock_at))
                .filter(Order::ID.eq(seen.id))
                .filter(Order::STATUS.eq(status::PLACING.to_owned()));
            update.exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        self.discard(tenant, who, seen.id).await
    }

    /// Trả lại mọi thứ lần đặt `id` đã lấy ở module khác: hàng đang giữ, lượt dùng mã giảm giá, điểm thưởng. Gọi bao nhiêu lần cũng được.
    async fn give_back(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
        attempt: i32,
    ) -> Result<(), Error> {
        self.let_go(tenant, who, id, attempt).await?;
        self.loyalty.drop_order(tenant, id).await?;
        match self.plugs.discounts() {
            Some(plug) => plug.release(tenant, id).await,
            None => Ok(()),
        }
    }

    /// Dọn một lần đặt đã đánh dấu bỏ. Không còn dấu thì không làm gì.
    pub(crate) async fn discard(
        &self,
        tenant: &TenantContext,
        who: &Who,
        id: Uuid,
    ) -> Result<(), Error> {
        let Some(order) = self.read_order(tenant, id).await? else {
            // Lệnh khác đã dọn xong, có khi TRƯỚC lúc lệnh này giữ hàng hay tính lượt mã giảm giá: trả lại lần nữa, không còn dòng nào để job tìm ra.
            return self.give_back(tenant, who, id, 1).await;
        };
        if order.status != status::PLACING || order.stock != stock::TO_RELEASE {
            return Ok(());
        }
        self.give_back(tenant, who, id, order.hold_attempt).await?;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let gone = transaction.delete::<Order>();
            let gone = gone
                .filter(Order::ID.eq(id))
                .filter(Order::STATUS.eq(status::PLACING.to_owned()))
                .filter(Order::STOCK.eq(stock::TO_RELEASE.to_owned()));
            if gone.exec().await? == 1 {
                transaction.delete::<Line>().filter(Line::ORDER_ID.eq(id)).exec().await?;
                transaction.delete::<Part>().filter(Part::ORDER_ID.eq(id)).exec().await?;
                let delete = transaction.delete::<OrderDiscount>();
                delete.filter(OrderDiscount::ORDER_ID.eq(id)).exec().await?;
            }
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Đơn theo ID, đã thành đơn thật.
    pub(crate) async fn placed_order(
        &self,
        tenant: &TenantContext,
        id: Uuid,
    ) -> Result<Order, Error> {
        let order = self.read_order(tenant, id).await?;
        order.filter(|order| order.status != status::PLACING).ok_or_else(order_not_found)
    }
}

/// Lấy hàng vừa đặt ra khỏi giỏ; phần người mua thêm vào trong lúc đang đặt thì ở lại. Giỏ không còn đủ hàng của lần đặt này thì lỗi: người mua vừa bớt hàng, hay lần đặt khác (khoá
/// khác, bấm hai nút, hai thẻ trình duyệt) vừa mua mất, và không ai muốn mua hai lần.
async fn take_from_cart(transaction: &TenantTx, cart: Uuid, ordered: &[Line]) -> Result<(), Error> {
    transaction.find::<Cart>().filter(Cart::ID.eq(cart)).for_update().one().await?;
    let rows = transaction.find::<CartLine>().filter(CartLine::CART_ID.eq(cart)).all().await?;
    if rows.is_empty() {
        return Err(cart_empty());
    }
    for line in ordered.iter().filter(|line| line.variant_id.is_some()) {
        let row = rows.iter().find(|row| Some(row.variant_id) == line.variant_id);
        let row = row.filter(|row| row.quantity >= line.quantity).ok_or_else(cart_changed)?;
        if row.quantity > line.quantity {
            let update = transaction.update::<CartLine>();
            let update = update.set(CartLine::QUANTITY, row.quantity - line.quantity);
            update.filter(CartLine::ID.eq(row.id)).exec().await?;
        } else {
            transaction.delete::<CartLine>().filter(CartLine::ID.eq(row.id)).exec().await?;
        }
    }
    Ok(())
}

/// Các dòng sẽ ghi của một lần đặt.
struct Rows {
    order: Order,
    lines: Vec<Line>,
    parts: Vec<Part>,
    discounts: Vec<OrderDiscount>,
}

#[expect(clippy::too_many_lines)]
fn rows(
    tenant: &TenantContext,
    ticket: &Ticket,
    who: &Who,
    purchase: &Purchase,
    id: Uuid,
    access_hash: Option<String>,
) -> Result<Rows, Error> {
    let tenant_id = TenantKey::new(tenant.id());
    let currency = purchase.currency;
    let totals = purchase.totals.as_ref();
    let totals = totals.ok_or_else(|| Error::internal("an order was placed without totals"))?;
    let now = Timestamp::now();
    let (mut lines, mut parts) = (Vec::new(), Vec::new());
    let position = |at: usize| i32::try_from(at).map_err(Error::internal);
    let part = |line_id: Uuid, at: i32, sums: &PartTotal| Part {
        id: Uuid::now_v7(),
        tenant_id,
        order_id: id,
        line_id,
        position: at,
        kind: line_kind::SHIPPING.to_owned(),
        variant_id: None,
        sku: String::new(),
        name: String::new(),
        label: String::new(),
        unit: String::new(),
        quantity: 1,
        tax_category: None,
        tax_rate: sums.tax_rate.clone(),
        amount_minor: sums.amount_minor,
        discount_minor: sums.discount_minor,
        net_minor: sums.net_minor,
        tax_minor: sums.tax_minor,
        total_minor: sums.total_minor,
        quoted_tax_rate: sums.tax_rate.clone(),
        quoted_tax_minor: sums.tax_minor,
        returned_quantity: 0,
    };
    for (at, (priced, sums)) in purchase.lines.iter().zip(&totals.lines).enumerate() {
        let (Some(info), Some(price)) = (&priced.info, &priced.price) else {
            return Err(Error::internal("an order was placed with an unpriced line"));
        };
        let line_id = Uuid::now_v7();
        for (one, sums) in priced.parts.iter().zip(sums) {
            parts.push(Part {
                kind: one.kind.clone(),
                variant_id: Some(one.variant_id),
                sku: one.sku.clone(),
                name: one.name.clone(),
                label: one.label.clone(),
                unit: one.unit.clone(),
                quantity: one.quantity,
                tax_category: one.tax_category.clone(),
                ..part(line_id, position(parts.len())?, sums)
            });
        }
        let sums = Sums::of(currency, sums)?;
        lines.push(Line {
            id: line_id,
            tenant_id,
            order_id: id,
            position: position(at)?,
            kind: info.kind.clone(),
            variant_id: Some(info.id),
            product_id: Some(info.product_id),
            sku: info.sku.clone(),
            name: info.name.clone(),
            label: info.label.clone(),
            unit: info.unit.clone(),
            image_file_id: info.image_file_id,
            quantity: priced.quantity,
            unit_price_minor: price.amount_minor,
            price_includes_tax: price.tax_included,
            price_list_id: price.price_list_id,
            amount_minor: sums.amount_minor,
            discount_minor: sums.discount_minor,
            net_minor: sums.net_minor,
            tax_minor: sums.tax_minor,
            total_minor: sums.total_minor,
        });
    }
    if let (Some(rate), Some(sums)) = (&purchase.shipping, &totals.shipping) {
        let line_id = Uuid::now_v7();
        parts.push(Part {
            name: rate.name.clone(),
            tax_category: Some(purchase.shop.shipping_tax_category.clone()),
            ..part(line_id, position(parts.len())?, sums)
        });
        lines.push(Line {
            id: line_id,
            tenant_id,
            order_id: id,
            position: position(lines.len())?,
            kind: line_kind::SHIPPING.to_owned(),
            variant_id: None,
            product_id: None,
            sku: String::new(),
            name: rate.name.clone(),
            label: String::new(),
            unit: String::new(),
            image_file_id: None,
            quantity: 1,
            unit_price_minor: rate.fee_minor,
            price_includes_tax: true,
            price_list_id: None,
            amount_minor: sums.amount_minor,
            discount_minor: sums.discount_minor,
            net_minor: sums.net_minor,
            tax_minor: sums.tax_minor,
            total_minor: sums.total_minor,
        });
    }
    let mut discounts = Vec::new();
    for (at, one) in purchase.discounts.iter().enumerate() {
        discounts.push(OrderDiscount {
            id: Uuid::now_v7(),
            tenant_id,
            order_id: id,
            position: position(at)?,
            source: one.source.to_owned(),
            code: one.code.clone(),
            label: one.label.clone(),
            amount_minor: one.amount_minor,
            on_shipping: one.on_shipping,
            reference: one.reference.clone(),
            base_minor: one.base_minor,
            explanation: one.explanation.clone(),
            points: one.points,
            lines: match one.points {
                Some(_) => Some(serde_json::to_string(&one.lines).map_err(Error::internal)?),
                None => None,
            },
        });
    }
    let goods =
        stocked(parts.iter().map(|part| (part.kind.as_str(), part.variant_id, part.quantity)));
    if goods.len() > STOCKED_MAX {
        return Err(Error::conflict(
            "orders.too_many_goods",
            "One order has at most {max} different goods, those inside bundles counted. Split it into several orders.",
        )
        .with_param("max", STOCKED_MAX));
    }
    let payment_method = purchase.payment_method.clone().unwrap_or_default();
    let hours = if payment_method == method::COD {
        purchase.shop.answer_hours
    } else {
        purchase.shop.payment_hours
    };
    let contact = &purchase.contact;
    let to = purchase.address.as_ref();
    // Lời hẹn đếm từ ngày đặt. Chỉ tổng tiền được so với điều người mua đã thấy: số ngày đổi giữa lúc xem và lúc bấm mà phí không đổi thì hẹn theo số mới, và câu trả lời nêu nó.
    let days = purchase.shipping.as_ref().and_then(|rate| rate.days);
    let promised = |pick: fn((i32, i32)) -> i32| {
        days.and_then(|days| crate::law::today(now).checked_add_days(pick(days).into()))
    };
    let order = Order {
        id,
        tenant_id,
        org_id: ticket.org_id,
        number: None,
        number_space: tenant.id().as_uuid(),
        status: status::PLACING.to_owned(),
        payment_status: crate::entity::payment_status::UNPAID.to_owned(),
        delivery_status: delivery_status::WAITING.to_owned(),
        stock: if goods.is_empty() { stock::NONE } else { stock::TO_HOLD }.to_owned(),
        hold_attempt: 1,
        stock_at: now,
        channel: ticket.channel.to_owned(),
        user_id: ticket.user_id,
        by_account: ticket.user_id.is_some(),
        customer_id: ticket.customer_id,
        buyer_name: contact.name.clone(),
        buyer_email: contact.email.clone(),
        buyer_phone: contact.phone.clone(),
        locale: contact.locale.clone(),
        recipient_name: to.map(|to| to.name.clone()),
        recipient_phone: to.and_then(|to| to.phone.clone()),
        country: to.map(|to| to.country.clone()),
        province_code: to.map(|to| to.province_code.clone()),
        province_name: to.map(|to| to.province_name.clone()),
        commune_code: to.map(|to| to.commune_code.clone()),
        commune_name: to.map(|to| to.commune_name.clone()),
        address_line: to.map(|to| to.line.clone()),
        note: purchase.note.clone(),
        staff_note: ticket.staff_note.clone(),
        currency: currency.code().to_owned(),
        goods_minor: totals.goods_minor,
        discount_minor: totals.discount_minor,
        shipping_minor: totals.shipping_minor,
        net_minor: totals.net_minor,
        tax_minor: totals.tax_minor,
        total_minor: totals.total_minor,
        agreed_minor: totals.total_minor,
        taxed_on: purchase.taxed_on,
        tax_final: false,
        tax_method: purchase.shop.tax_method.as_str().to_owned(),
        paid_minor: 0,
        refunded_minor: 0,
        refunding_minor: 0,
        returned_minor: 0,
        refund_since: None,
        payment_method,
        shipping_method: purchase
            .shipping
            .as_ref()
            .map(|rate| rate.name.clone())
            .unwrap_or_default(),
        shipping_code: purchase
            .shipping
            .as_ref()
            .map(|rate| rate.code.clone())
            .filter(|code| code.len() <= 100),
        pickup: purchase.shipping.as_ref().is_some_and(|rate| rate.pickup),
        confirmed_age: purchase.min_age,
        no_cash: purchase.no_cash,
        return_days: purchase.shop.return_days,
        checkout_key: ticket.key.clone(),
        checkout_space: ticket.space.clone(),
        asked: ticket.asked.clone(),
        cart_id: ticket.cart_id,
        access_hash,
        // Đơn 0 đồng thì không chờ tiền; cửa hàng vẫn phải trả lời.
        expires_at: Some(now + Duration::from_hours(hours.into())),
        cancel_reason: None,
        carrier: None,
        tracking_code: None,
        placed_at: None,
        confirmed_at: None,
        shipped_at: None,
        left_at: None,
        promised_from: promised(|(fewest, _)| fewest),
        promised_by: promised(|(_, most)| most),
        late_told_at: None,
        address_changed_at: None,
        delivered_at: None,
        delivery_recorded_at: None,
        completed_at: None,
        cancelled_at: None,
        erase_asked_at: None,
        erased_at: None,
        names_erased_at: None,
        created_by: who.user_id,
        created_by_kind: who.kind.clone(),
        created_at: now,
        updated_at: now,
    };
    check(currency, &order, &parts)?;
    Ok(Rows { order, lines, parts, discounts })
}

/// Chốt cuối trước khi ghi: đơn đúng bằng tổng các phần.
fn check(
    currency: autoxide_kernel::currency::Currency,
    order: &Order,
    parts: &[Part],
) -> Result<(), Error> {
    let sum = |pick: fn(&Part) -> i64| totals::add(currency, parts.iter().map(pick));
    let same = sum(|part| part.total_minor)? == order.total_minor
        && sum(|part| part.net_minor)? == order.net_minor
        && sum(|part| part.tax_minor)? == order.tax_minor;
    if same { Ok(()) } else { Err(Error::internal("an order differs from the sum of its parts")) }
}
