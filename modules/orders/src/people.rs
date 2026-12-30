//! Dữ liệu cá nhân trong đơn: xuất, xoá theo tài khoản và theo email / số điện thoại / ID khách. Chỉ dùng database của khách thuê nên chạy cả khi module bị tắt.
//!
//! Đơn là hợp đồng và chứng từ, luật bắt giữ (`law.rs`), nên "xoá" là ẩn danh dần:
//! 1. ngay khi có yêu cầu và đơn đã đóng: bỏ email, số điện thoại, ghi chú, dấu tài khoản, mã mở đơn — không luật nào bắt giữ chúng;
//! 2. đơn còn đang làm: ghi lại yêu cầu, làm bước 1 khi đơn đóng (không thì không giao được hàng cho họ);
//! 3. tên và địa chỉ là phần của hợp đồng: giữ tới hết hạn luật rồi bỏ nốt. Không ai yêu cầu thì cũng bỏ hết sau hạn giữ chứng từ.
//!
//! Con số, hàng, thuế không phải dữ liệu cá nhân khi đã bỏ các phần trên, nên ở lại.

use std::sync::Arc;

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler};
use autoxide_kernel::privacy::{PeoplePage, PersonalData, Subject, SubjectData, deleted_user};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::cart::drop_cart;
use crate::entity::{Cart, CartLine, History, Line, Order, Payment, Return, status};
use crate::law;
use crate::read::placed;
use crate::service::OrderService;

const BATCH: u64 = 100;
/// Thứ còn lại ở chỗ tên người đã bỏ.
const FORGOTTEN: &str = "—";

pub(crate) struct People;

fn is_closed(order: &Order) -> bool {
    [status::COMPLETED, status::CANCELLED, status::DELIVERED].contains(&order.status.as_str())
}

/// Bước 1: bỏ phần không luật nào bắt giữ.
async fn forget_contacts(transaction: &TenantTx, order: &Order) -> Result<(), Error> {
    let now = Timestamp::now();
    let update = transaction.update::<Order>();
    let update = update
        .set(Order::BUYER_EMAIL, None)
        .set(Order::BUYER_PHONE, None)
        .set(Order::RECIPIENT_PHONE, None)
        .set(Order::NOTE, None)
        .set(Order::STAFF_NOTE, None)
        .set(Order::USER_ID, None)
        .set(Order::CUSTOMER_ID, None)
        .set(Order::ACCESS_HASH, None)
        .set(Order::ERASED_AT, Some(now))
        .set(Order::ERASE_ASKED_AT, order.erase_asked_at.or(Some(now)))
        // Chỗ đặt khoá mang ID tài khoản: thay bằng ID đơn, vẫn duy nhất.
        .set(Order::CHECKOUT_SPACE, format!("erased:{}", order.id));
    update.filter(Order::ID.eq(order.id)).exec().await?;
    let update = transaction.update::<Return>().set(Return::NOTE, None).set(Return::ANSWER, None);
    update.filter(Return::ORDER_ID.eq(order.id)).exec().await?;
    // Cả ghi chú do nhân viên viết: họ viết về người mua. Lý do huỷ là mã, ở cột riêng của đơn.
    let update = transaction.update::<History>().set(History::NOTE, None);
    update.filter(History::ORDER_ID.eq(order.id)).exec().await?;
    let update = transaction.update::<Payment>().set(Payment::NOTE, None);
    update.filter(Payment::ORDER_ID.eq(order.id)).exec().await?;
    Ok(())
}

/// Bước 3: bỏ nốt tên và địa chỉ. Tỉnh ở lại cho thống kê.
async fn forget_names(transaction: &TenantTx, order: &Order) -> Result<(), Error> {
    forget_contacts(transaction, order).await?;
    let gone = order.address_line.as_ref().map(|_| FORGOTTEN.to_owned());
    let update = transaction.update::<Order>();
    let update = update
        .set(Order::BUYER_NAME, FORGOTTEN.to_owned())
        .set(Order::NAMES_ERASED_AT, Some(Timestamp::now()))
        .set(Order::RECIPIENT_NAME, gone.clone())
        .set(Order::ADDRESS_LINE, gone)
        .set(Order::COMMUNE_CODE, None)
        .set(Order::COMMUNE_NAME, None);
    update.filter(Order::ID.eq(order.id)).exec().await.map(drop)
}

/// Làm yêu cầu xoá trên các đơn khớp `which`: đơn đã đóng thì bỏ ngay, đơn đang làm thì ghi lại để làm khi nó đóng.
async fn erase(tenant: &TenantContext, which: impl Fn() -> Cond<Order>) -> Result<(), Error> {
    let which = &which;
    let attempt = || async move {
        let transaction = tenant.db().begin_write().await?;
        let find = transaction.find::<Order>().filter(which()).for_update();
        for order in find.order_asc(Order::ID).all().await? {
            if is_closed(&order) {
                forget_contacts(&transaction, &order).await?;
            } else {
                let update = transaction.update::<Order>();
                let update = update.set(Order::ERASE_ASKED_AT, Some(Timestamp::now()));
                update.filter(Order::ID.eq(order.id)).exec().await?;
            }
        }
        transaction.commit().await
    };
    tenant.db().write_with_retry(attempt).await
}

/// Lượt đầu ngày: đơn vừa đóng có yêu cầu xoá đang chờ, và đơn hết hạn phải giữ.
pub(crate) async fn forget_due(tenant: &TenantContext) -> Result<(), Error> {
    let now = Timestamp::now();
    let asked = || {
        let closed = [status::COMPLETED, status::CANCELLED, status::DELIVERED].map(str::to_owned);
        Cond::all()
            .with(Order::ERASE_ASKED_AT.is_not_null())
            .with(Order::ERASED_AT.is_null())
            .with(Order::STATUS.is_in(closed))
    };
    let read = tenant.db().read_latest();
    if read.find::<Order>().filter(asked()).exists().await? {
        erase(tenant, asked).await?;
    }
    let old = |months: i32| now.checked_add_months(-months);
    // Người đã yêu cầu xoá: hết hạn giữ hợp đồng là bỏ nốt. Người không yêu cầu: hết hạn giữ chứng từ.
    let ends = [(true, old(law::contract_months(now))), (false, old(law::books_months(now)))];
    for (asked, before) in ends {
        let Some(before) = before else { continue };
        loop {
            let find = tenant.db().read_latest();
            let find = find.find::<Order>().filter(placed());
            let find = find
                .filter(Order::PLACED_AT.lt(Some(before)))
                .filter(Order::NAMES_ERASED_AT.is_null());
            let find = if asked { find.filter(Order::ERASED_AT.is_not_null()) } else { find };
            let rows = find.order_asc(Order::PLACED_AT).limit(BATCH).all().await?;
            if rows.is_empty() {
                break;
            }
            let transaction = tenant.db().begin_write().await?;
            for order in &rows {
                forget_names(&transaction, order).await?;
            }
            transaction.commit().await?;
        }
    }
    Ok(())
}

async fn orders_json(tenant: &TenantContext, which: Cond<Order>) -> Result<Vec<Value>, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Order>().filter(which).filter(placed());
    let orders = find.order_asc(Order::ID).all().await?;
    let mut found = Vec::with_capacity(orders.len());
    for chunk in orders.chunks(200) {
        let ids = chunk.iter().map(|order| order.id);
        let find = read.find::<Line>().filter(Line::ORDER_ID.is_in(ids));
        let lines = find.order_asc(Line::POSITION).all().await?;
        for order in chunk {
            let own = lines.iter().filter(|line| line.order_id == order.id);
            let own: Vec<Value> = own
                .map(|line| json!({"name": line.name, "label": line.label, "quantity": line.quantity, "total_minor": line.total_minor}))
                .collect();
            found.push(json!({
                "id": order.id,
                "number": order.number,
                "status": order.status,
                "placed_at": order.placed_at,
                "currency": order.currency,
                "total_minor": order.total_minor,
                "buyer_name": order.buyer_name,
                "buyer_email": order.buyer_email,
                "buyer_phone": order.buyer_phone,
                "recipient_name": order.recipient_name,
                "recipient_phone": order.recipient_phone,
                "province": order.province_name,
                "commune": order.commune_name,
                "address": order.address_line,
                "note": order.note,
                "lines": own,
                // Nói trước điều sẽ còn lại sau khi xoá, và vì sao (Luật 91/2025/QH15 Điều 14).
                "kept_after_erasure": "The name, address, goods and amounts of an order are kept as long as the law on contracts and accounting requires.",
            }));
        }
    }
    Ok(found)
}

#[autoxide_kernel::async_trait]
impl PersonalData for People {
    async fn export(&self, tenant: &TenantContext, user_id: Uuid) -> Result<Value, Error> {
        let read = tenant.db().read_latest();
        let carts = read.find::<Cart>().filter(Cart::USER_ID.eq(Some(user_id))).all().await?;
        let ids = carts.iter().map(|cart| cart.id);
        let find = read.find::<CartLine>().filter(CartLine::CART_ID.is_in(ids));
        let lines = find.order_asc(CartLine::ID).all().await?;
        let find = read.find::<History>().filter(History::CREATED_BY.eq(Some(user_id)));
        let entered = Order::CREATED_BY.eq(Some(user_id));
        Ok(json!({
            "orders": orders_json(tenant, Order::USER_ID.eq(Some(user_id))).await?,
            "cart": lines.iter()
                .map(|line| json!({"variant_id": line.variant_id, "quantity": line.quantity}))
                .collect::<Vec<_>>(),
            // Việc người này làm cho cửa hàng: chỉ con số, vì đơn là của người khác.
            "orders_entered": read.find::<Order>().filter(entered).filter(placed()).count().await?,
            "steps_taken": find.count().await?,
        }))
    }

    /// Những tài khoản mà phần nhận `USER_DELETED` ở dưới còn thứ để bỏ: người mua (tài khoản trong phiên của họ, hay của hồ sơ khách), người nhập đơn, người ghi một bước, một khoản tiền. KHÔNG nêu ID hồ sơ
    /// khách (`customer_id`): nó không phải tài khoản, nêu ra là mọi module xoá thứ ghi theo ID đó.
    async fn people(&self, tenant: &TenantContext, page: &PeoplePage) -> Result<Vec<Uuid>, Error> {
        let read = tenant.db().read_latest();
        let orders = || read.find::<Order>();
        Ok(page.merge([
            page.read(orders(), Order::USER_ID).await?,
            page.read(orders(), Order::CREATED_BY).await?,
            page.read(read.find::<Cart>(), Cart::USER_ID).await?,
            page.read(read.find::<Return>(), Return::CREATED_BY).await?,
            page.read(read.find::<Payment>(), Payment::CREATED_BY).await?,
            page.read(read.find::<History>(), History::CREATED_BY).await?,
        ]))
    }
}

#[autoxide_kernel::async_trait]
impl EventHandler for People {
    /// Tài khoản bị xoá: đơn của họ ẩn danh theo ba bước trên, giỏ xoá hẳn, và bỏ dấu tên họ khỏi việc họ từng làm cho cửa hàng.
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let Some(user) = deleted_user(event) else { return Ok(()) };
        let tenant = &event.tenant;
        erase(tenant, || Order::USER_ID.eq(Some(user))).await?;
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>().set(Order::CREATED_BY, None);
            update.filter(Order::CREATED_BY.eq(Some(user))).exec().await?;
            // Đơn còn đang làm: tài khoản không còn, nên chỉ còn đường liên hệ trên đơn cho tới khi nó đóng.
            let find = transaction.find::<Order>().filter(Order::USER_ID.eq(Some(user)));
            for order in find.for_update().order_asc(Order::ID).all().await? {
                // Chỗ đặt khoá cũng mang ID tài khoản.
                let space = format!("gone:{}", order.id);
                let update = transaction.update::<Order>().set(Order::USER_ID, None);
                let update = update.set(Order::CHECKOUT_SPACE, space);
                update.filter(Order::ID.eq(order.id)).exec().await?;
            }
            let update = transaction.update::<Return>().set(Return::CREATED_BY, None);
            update.filter(Return::CREATED_BY.eq(Some(user))).exec().await?;
            let update = transaction.update::<Payment>().set(Payment::CREATED_BY, None);
            update.filter(Payment::CREATED_BY.eq(Some(user))).exec().await?;
            let find = transaction.find::<Cart>().filter(Cart::USER_ID.eq(Some(user)));
            for cart in find.for_update().order_asc(Cart::ID).all().await? {
                drop_cart(&transaction, cart.id).await?;
            }
            // Chỗ duy nhất chạm vào dòng lịch sử đã ghi: bỏ dấu tên, không đổi việc đã làm.
            let update = transaction.update::<History>().set(History::CREATED_BY, None);
            update.filter(History::CREATED_BY.eq(Some(user))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }
}

/// `customers` xoá hẳn một hồ sơ. Đơn nhân viên nhập trước khi hồ sơ nối với tài khoản chỉ mang ID hồ sơ, không mang ID tài khoản: người đó xoá tài khoản thì chỉ tin này nói tới đơn ấy.
pub(crate) const CUSTOMER_DELETED: &str = "customers.customer_deleted";

pub(crate) struct Deleted;

#[autoxide_kernel::async_trait]
impl EventHandler for Deleted {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let gone = event.payload["customer_id"].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let gone = gone.ok_or_else(|| Error::internal("a deleted customer has no id"))?;
        // Cửa hàng xoá hồ sơ thì đơn còn nguyên; chỉ người đó đòi xoá dữ liệu (hay xoá tài khoản) thì đơn mới ẩn danh.
        if event.payload["erased"].as_bool() != Some(true) {
            return Ok(());
        }
        // Kèm các hồ sơ từng gộp vào nó: tin gộp có thể tới sau tin này, khi đó đơn còn mang ID cũ.
        let merged = event.payload["merged_ids"].as_array().into_iter().flatten();
        let merged = merged.filter_map(|id| id.as_str().and_then(|raw| Uuid::parse_str(raw).ok()));
        let gone: Vec<Option<Uuid>> = merged.chain([gone]).map(Some).collect();
        erase(&event.tenant, || Order::CUSTOMER_ID.is_in(gone.iter().copied())).await
    }
}

/// `customers` gộp hai hồ sơ: đơn của hồ sơ đã mất nay thuộc hồ sơ ở lại, để lọc, xuất, xoá theo khách không sót đơn nào.
pub(crate) const CUSTOMER_MERGED: &str = "customers.customer_merged";

pub(crate) struct Merged(pub(crate) Arc<OrderService>);

#[autoxide_kernel::async_trait]
impl EventHandler for Merged {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let id =
            |name: &str| event.payload[name].as_str().and_then(|raw| Uuid::parse_str(raw).ok());
        let (Some(gone), Some(stays)) = (id("merged_id"), id("customer_id")) else {
            return Err(Error::internal("the event of merged customers has no ids"));
        };
        let tenant = &event.tenant;
        // Hồ sơ ở lại có thể đã gộp tiếp vào hồ sơ khác mà event này tới muộn: hỏi hồ sơ cuối cùng.
        let last = self.0.customers.customers(tenant, &[gone]).await?;
        let stays = last.get(&gone).map_or(stays, |customer| customer.id);
        self.0.hand_over(tenant, gone, stays).await
    }
}

/// Số khách hỏi `customers` mỗi lần.
const ASKED: u64 = if cfg!(test) { 2 } else { 500 };

impl OrderService {
    /// Đơn của hồ sơ `gone` nay thuộc hồ sơ `stays`.
    async fn hand_over(
        &self,
        tenant: &TenantContext,
        gone: Uuid,
        stays: Uuid,
    ) -> Result<(), Error> {
        let attempt = || async move {
            let transaction = tenant.db().begin_write().await?;
            let update = transaction.update::<Order>().set(Order::CUSTOMER_ID, Some(stays));
            update.filter(Order::CUSTOMER_ID.eq(Some(gone))).exec().await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(attempt).await
    }

    /// Hỏi lại mọi khách đang có đơn: hồ sơ gộp lúc module bị tắt trên máy chủ thì event của lần gộp không tới đây.
    pub(crate) async fn follow_merged(&self, tenant: &TenantContext) -> Result<(), Error> {
        let mut after = Uuid::nil();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Order>().filter(Order::CUSTOMER_ID.gt(Some(after)));
            let find = find.select((Order::CUSTOMER_ID,)).group_by(Order::CUSTOMER_ID);
            let found = find.order_asc(Order::CUSTOMER_ID).limit(ASKED).all().await?;
            let ids: Vec<Uuid> = found.into_iter().filter_map(|(id,)| id).collect();
            let Some(last) = ids.last() else { return Ok(()) };
            after = *last;
            for (asked, customer) in self.customers.customers(tenant, &ids).await? {
                if customer.id != asked {
                    self.hand_over(tenant, asked, customer.id).await?;
                }
            }
        }
    }
}

/// Đơn của người này. Số điện thoại NGƯỜI NHẬN ở đơn của người khác cũng là dữ liệu của họ, nhưng đơn thì không phải: xem [`recipient_only`].
fn matching(subject: &Subject) -> Option<Cond<Order>> {
    Some(match subject {
        Subject::Email(email) => Order::BUYER_EMAIL.eq(Some(email.clone())),
        Subject::Phone(phone) => Order::BUYER_PHONE.eq(Some(phone.clone())),
        Subject::Contact(id) => Order::CUSTOMER_ID.eq(Some(*id)),
        _ => return None,
    })
}

/// Email, số điện thoại trên đơn của một TÀI KHOẢN do chủ tài khoản tự gõ, có thể là của người khác: không xuất cả đơn cho người chỉ nêu ra địa chỉ đó.
fn only_theirs(subject: &Subject, which: Cond<Order>) -> Cond<Order> {
    match subject {
        Subject::Contact(_) => which,
        // Đơn của tài khoản mà cũng mở được bằng mã (bản trước có lúc cấp): mã đã gửi tới chính email này, nên người giữ email là người mua. Số điện thoại thì chưa ai được gửi gì.
        Subject::Email(_) => Cond::all().with(which).with(
            Cond::any().with(Order::BY_ACCOUNT.eq(false)).with(Order::ACCESS_HASH.is_not_null()),
        ),
        _ => Cond::all().with(which).with(Order::BY_ACCOUNT.eq(false)),
    }
}

#[autoxide_kernel::async_trait]
impl SubjectData for People {
    async fn export(&self, tenant: &TenantContext, subject: &Subject) -> Result<Value, Error> {
        let Some(which) = matching(subject) else { return Ok(Value::Null) };
        let orders = orders_json(tenant, only_theirs(subject, which.clone())).await?;
        let read = tenant.db().read_latest();
        let named = match subject {
            Subject::Contact(_) => 0,
            _ => {
                let all = read.find::<Order>().filter(which).filter(placed()).count().await?;
                all.saturating_sub(i64::try_from(orders.len()).unwrap_or(i64::MAX))
            }
        };
        let received = match subject {
            Subject::Phone(phone) => {
                let to = Order::RECIPIENT_PHONE.eq(Some(phone.clone()));
                read.find::<Order>().filter(to).filter(placed()).count().await?
            }
            _ => 0,
        };
        if orders.is_empty() && named == 0 && received == 0 {
            return Ok(Value::Null);
        }
        Ok(json!({
            "orders": orders,
            // Đơn của một tài khoản ghi địa chỉ này: chưa chắc là của người đang hỏi.
            "named_in_orders_of_accounts": named,
            // Đơn giao tới số này, kể cả đơn người khác đặt.
            "orders_delivered_to_this_phone": received,
        }))
    }

    async fn erase(&self, tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
        let Some(which) = matching(subject) else { return Ok(()) };
        let result = async {
            erase(tenant, || only_theirs(subject, which.clone())).await?;
            forget_elsewhere(tenant, subject).await
        };
        result.await.inspect_err(|error| {
            // Chỉ mã lỗi: câu lỗi có thể nhắc lại địa chỉ.
            tracing::error!(code = error.code(), "a data subject is not erased yet");
        })
    }
}

/// Gỡ đúng email hay số này khỏi các đơn đã đóng của người khác.
async fn forget_elsewhere(tenant: &TenantContext, subject: &Subject) -> Result<(), Error> {
    let closed = || {
        let closed = [status::COMPLETED, status::CANCELLED, status::DELIVERED].map(str::to_owned);
        Order::STATUS.is_in(closed)
    };
    let closed = &closed;
    let attempt = || async move {
        let transaction = tenant.db().begin_write().await?;
        match subject {
            Subject::Email(email) => {
                let update = transaction.update::<Order>().set(Order::BUYER_EMAIL, None);
                let update = update.filter(Order::BUYER_EMAIL.eq(Some(email.clone())));
                update.filter(closed()).exec().await?;
            }
            Subject::Phone(phone) => {
                let update = transaction.update::<Order>().set(Order::BUYER_PHONE, None);
                let update = update.filter(Order::BUYER_PHONE.eq(Some(phone.clone())));
                update.filter(closed()).exec().await?;
                let update = transaction.update::<Order>().set(Order::RECIPIENT_PHONE, None);
                let update = update.filter(Order::RECIPIENT_PHONE.eq(Some(phone.clone())));
                update.filter(closed()).exec().await?;
            }
            _ => {}
        }
        transaction.commit().await
    };
    tenant.db().write_with_retry(attempt).await
}
