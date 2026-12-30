//! Đọc đơn. Nhân viên: theo quyền và nút của đơn, mỗi lần đọc ghi nhật ký đọc dữ liệu cá nhân. Người mua: chỉ đơn của chính tài khoản họ, hay đơn mở bằng mã bí
//! mật. Đơn còn đang đặt không ai thấy ([`placed`]).

use std::collections::HashMap;

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::{Col, Cond, Queries as _, TenantLatest};
use autoxide_kernel::error::Error;
use autoxide_kernel::pagination::{Page, PageRequest};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::{Duration, Timestamp};
use modules_common::{caller::own_session, scope};
use uuid::Uuid;

use crate::entity::{History, Line, Order, OrderDiscount, Part, Payment, status};
use crate::errors::order_not_found;
use crate::law;
use crate::permissions::ORDERS_READ;
use crate::returns::ReturnView;
use crate::service::OrderService;
use crate::settings::{self, Shop};

/// Trường dữ liệu cá nhân một lần đọc đơn trả ra, cho nhật ký.
const PERSONAL: [&str; 6] =
    ["buyer_name", "buyer_email", "buyer_phone", "recipient_name", "recipient_phone", "address"];

/// Điều kiện "đã là đơn thật". Mọi câu đọc danh sách đơn phải có nó.
pub(crate) fn placed() -> Cond<Order> {
    Order::STATUS.ne(status::PLACING.to_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct OrderFilter {
    pub org_id: Option<Uuid>,
    pub status: Option<String>,
    pub payment_status: Option<String>,
    pub delivery_status: Option<String>,
    pub customer_id: Option<Uuid>,
    pub number: Option<String>,
    /// Đặt từ lúc này (kể cả) tới trước lúc này.
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    /// Cửa hàng đang nợ tiền hoàn.
    pub refund_waiting: bool,
    /// Không đủ hàng để giao.
    pub stock_short: bool,
}

/// ID nhỏ nhất của một dòng tạo lúc `at`: UUIDv7 bắt đầu bằng 48 bit mili giây, nên lọc theo ngày đi được trên index sắp theo ID.
fn first_id(at: Timestamp) -> Uuid {
    let millis = u128::try_from(at.as_unix_millis().max(0)).unwrap_or_default();
    Uuid::from_u128((millis & 0xffff_ffff_ffff) << 80)
}

impl OrderFilter {
    pub(crate) fn condition(&self) -> Cond<Order> {
        let mut all = Cond::all().with(placed());
        if let Some(org) = self.org_id {
            all = all.with(Order::ORG_ID.eq(org));
        }
        if let Some(status) = &self.status {
            all = all.with(Order::STATUS.eq(status.clone()));
        }
        if let Some(status) = &self.payment_status {
            all = all.with(Order::PAYMENT_STATUS.eq(status.clone()));
        }
        if let Some(status) = &self.delivery_status {
            all = all.with(Order::DELIVERY_STATUS.eq(status.clone()));
        }
        if let Some(customer) = self.customer_id {
            all = all.with(Order::CUSTOMER_ID.eq(Some(customer)));
        }
        if let Some(number) = &self.number {
            all = all.with(Order::NUMBER.eq(Some(number.trim().to_uppercase())));
        }
        // Đơn được đặt chậm hơn lúc tạo ID nhiều nhất chừng một lần đặt dở; thêm một giờ cho chắc.
        if let Some(from) = self.from {
            all = all.with(Order::PLACED_AT.gte(Some(from)));
            all = all.with(Order::ID.gte(first_id(from - Duration::from_hours(1))));
        }
        if let Some(to) = self.to {
            all = all.with(Order::PLACED_AT.lt(Some(to)));
            all = all.with(Order::ID.lt(first_id(to)));
        }
        if self.refund_waiting {
            all = all.with(Order::REFUND_SINCE.is_not_null());
        }
        if self.stock_short {
            all = all.with(Order::STOCK.eq(crate::entity::stock::SHORT.to_owned()));
        }
        all
    }
}

/// Một đơn với mọi thứ của nó.
#[derive(Debug, Clone)]
pub(crate) struct OrderView {
    pub order: Order,
    pub lines: Vec<Line>,
    pub parts: Vec<Part>,
    pub discounts: Vec<OrderDiscount>,
    pub payments: Vec<Payment>,
    pub returns: Vec<ReturnView>,
    pub shop: Shop,
}

impl OrderView {
    /// Chậm nhất lúc nào phải hoàn xong tiền đang nợ.
    pub(crate) fn refund_by(&self) -> Option<Timestamp> {
        let since = self.order.refund_since?;
        Some(since + Duration::from_days(law::refund_days(since).into()))
    }
}

/// Ai đang đòi xem đơn của mình.
#[derive(Clone)]
pub(crate) enum Mine {
    Account(Uuid),
    /// Băm của mã bí mật.
    Secret(String),
}

/// Tài khoản của người đang tự xem đơn của mình; bên gọi khác bị từ chối.
pub(crate) fn account(principal: &Principal) -> Result<Uuid, Error> {
    own_session(principal).ok_or_else(|| {
        Error::forbidden(
            "orders.own_session_required",
            "Only the person themselves can do this, signed in to the website: not an API key, an app, an AI agent or support staff.",
        )
    })
}

impl OrderService {
    pub(crate) async fn view(
        &self,
        tenant: &TenantContext,
        order: Order,
    ) -> Result<OrderView, Error> {
        let read = tenant.db().read_latest();
        let id = order.id;
        let find = read.find::<Line>().filter(Line::ORDER_ID.eq(id));
        let lines = find.order_asc(Line::POSITION).all().await?;
        let find = read.find::<Part>().filter(Part::ORDER_ID.eq(id));
        let parts = find.order_asc(Part::POSITION).all().await?;
        let find = read.find::<OrderDiscount>().filter(OrderDiscount::ORDER_ID.eq(id));
        let discounts = find.order_asc(OrderDiscount::POSITION).all().await?;
        let find = read.find::<Payment>().filter(Payment::ORDER_ID.eq(id));
        let payments = find.order_asc(Payment::ID).all().await?;
        let returns = self.returns_of(tenant, id).await?;
        let shop = settings::shop(&read, tenant, order.org_id).await?;
        Ok(OrderView { order, lines, parts, discounts, payments, returns, shop })
    }

    /// Ghi nhật ký rằng `principal` vừa đọc người mua của các đơn `ids`.
    pub(crate) async fn note_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        ids: &[Uuid],
    ) -> Result<(), Error> {
        self.reads.record(tenant, principal, "orders", "orders.order", ids, &PERSONAL).await
    }

    pub(crate) async fn list_orders(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        filter: &OrderFilter,
        page: &PageRequest,
    ) -> Result<Page<Order>, Error> {
        let no_owner: Option<Col<Order, Uuid>> = None;
        let read = tenant.db().read_latest();
        let find = read.find::<Order>();
        let find = find.filter(principal.scope(&ORDERS_READ, Order::ORG_ID, no_owner)?);
        let page = find.filter(filter.condition()).page(Order::ID, page).await?;
        let ids: Vec<Uuid> = page.data.iter().map(|order| order.id).collect();
        self.note_read(tenant, principal, &ids).await?;
        Ok(page)
    }

    /// Đơn `id` cho nhân viên. Ngoài phạm vi thì 404.
    pub(crate) async fn order_to_read(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
    ) -> Result<OrderView, Error> {
        let order = self.placed_order(tenant, id).await?;
        let read = tenant.db().read_latest();
        scope::read(principal, &read, &ORDERS_READ, order.org_id, order_not_found).await?;
        self.note_read(tenant, principal, &[id]).await?;
        self.view(tenant, order).await
    }

    pub(crate) async fn list_history(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        id: Uuid,
        page: &PageRequest,
    ) -> Result<Page<History>, Error> {
        let order = self.placed_order(tenant, id).await?;
        let read = tenant.db().read_latest();
        scope::read(principal, &read, &ORDERS_READ, order.org_id, order_not_found).await?;
        // Ghi chú trong lịch sử có thể là lời của người mua.
        self.reads.record(tenant, principal, "orders", "orders.order", &[id], &["note"]).await?;
        read.find::<History>().filter(History::ORDER_ID.eq(id)).page(History::ID, page).await
    }

    pub(crate) async fn my_orders(
        &self,
        tenant: &TenantContext,
        user: Uuid,
        page: &PageRequest,
    ) -> Result<Page<Order>, Error> {
        let read = tenant.db().read_latest();
        let find = read.find::<Order>().filter(Order::USER_ID.eq(Some(user)));
        find.filter(placed()).page(Order::ID, page).await
    }

    /// Đơn `id` của chính người đang hỏi. Của người khác, hay không có: cùng một câu trả lời.
    pub(crate) async fn my_order(
        &self,
        tenant: &TenantContext,
        mine: &Mine,
        id: Uuid,
    ) -> Result<Order, Error> {
        let order = self.placed_order(tenant, id).await?;
        let own = match mine {
            Mine::Account(user) => order.user_id == Some(*user),
            Mine::Secret(hash) => order.access_hash.as_ref() == Some(hash),
        };
        if own { Ok(order) } else { Err(order_not_found()) }
    }

    /// Đơn mang số `number` mở bằng mã `secret`. Sai số, sai mã, đơn của tài khoản: cùng một câu trả lời. Tìm bằng số rồi so băm, nên thời gian trả lời không nói gì
    /// về mã.
    pub(crate) async fn guest_order(
        &self,
        tenant: &TenantContext,
        number: &str,
        secret: &str,
    ) -> Result<(Order, Mine), Error> {
        let hash = sha256(secret.trim());
        let read = tenant.db().read_latest();
        let number = Some(number.trim().to_uppercase());
        let find = read.find::<Order>().filter(Order::NUMBER.eq(number)).filter(placed());
        // Dữ liệu cũ có thể có hai đơn cùng số (`Order::number_space`): mã nói là đơn nào.
        let rows = find.order_asc(Order::ID).limit(10).all().await?;
        let order = rows.into_iter().find(|order| order.access_hash.as_ref() == Some(&hash));
        let order = order.ok_or_else(order_not_found)?;
        Ok((order, Mine::Secret(hash)))
    }

    /// Các bước công khai của đơn, cho người mua: việc gì, lúc nào. Không ai làm, không ghi chú.
    pub(crate) async fn steps(
        &self,
        tenant: &TenantContext,
        order: Uuid,
    ) -> Result<Vec<History>, Error> {
        let shown =
            ["placed", "confirmed", "preparing", "shipped", "delivered", "completed", "cancelled"];
        let read = tenant.db().read_latest();
        let find = read.find::<History>().filter(History::ORDER_ID.eq(order));
        let find = find.filter(History::ACTION.is_in(shown.map(str::to_owned)));
        find.order_asc(History::ID).limit(100).all().await
    }
}

/// Phần của những đơn `ids`, theo đơn, đúng thứ tự.
pub(crate) async fn parts_by_order(
    read: &TenantLatest<'_>,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<Part>>, Error> {
    let find = read.find::<Part>().filter(Part::ORDER_ID.is_in(ids.iter().copied()));
    let mut found: HashMap<Uuid, Vec<Part>> = HashMap::new();
    for part in find.order_asc(Part::POSITION).all().await? {
        found.entry(part.order_id).or_default().push(part);
    }
    Ok(found)
}

/// Lần đặt hàng dở có thể sống tới lúc này: hằng dùng chung để phép lọc theo ngày ở trên không bỏ sót.
const _: () = assert!(crate::checkout::ABANDONED.as_mins() < 60);
