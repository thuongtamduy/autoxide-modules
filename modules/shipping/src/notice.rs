//! Báo người mua và cửa hàng, sau khi việc đã xong (nghe event của chính module, không gửi trong transaction của kiện).
//!
//! - **Người mua** (qua `orders::api::Orders::tell_buyer`: thông báo khi có tài khoản, thư khi không; module này không biết họ là ai): đang giao tới, giao hụt, hàng sẵn sàng để tới lấy,
//!   hàng tới muộn hơn đã hứa. "Đã đưa cho vận chuyển" và "đã giao" thì `orders` đã báo, nên ở đây không báo lần nữa.
//! - **Cửa hàng** (module `notifications` của core, "nếu có"): giao hụt, hàng về chờ xem, kiện vướng, kiện tới muộn, tiền thu hộ lệch, tin của hãng chưa biết của kiện nào; tới người có quyền làm việc đó ở nút bán.
//!
//! Tin chỉ có số kiện, số đơn: không tên, không địa chỉ, không tên hàng.

use std::sync::Arc;

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::mail::MailTemplate;
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, Notification, NotificationKind, NotificationTemplate, Notifier,
    Recipient,
};
use orders::api::BuyerMessage;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::ParcelStatus as Status;
use crate::entity::{Parcel, Update, kind};
use crate::errors::is_refusal;
use crate::permissions::{SHIPPING_CASH, SHIPPING_WRITE};
use crate::service::ShippingService;
use crate::steps::{is_over, status_of};
use crate::updates::long_undecided;

const BOTH: &[Channel] = &[Channel::InApp, Channel::Email];

/// Trang của giao diện mở từ thông báo (`docs/DECISIONS.md`).
const PARCELS_PAGE: &str = "/shipping/parcels";
const CASH_PAGE: &str = "/shipping/collections";
const UPDATES_PAGE: &str = "/shipping/updates";

const fn kind(template: NotificationTemplate) -> NotificationKind {
    NotificationKind::new(Category::Transactional, BOTH, template).server_only()
}

const COMING: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_in_transit",
    "Order {number} is being delivered",
    "Your order {number} is being delivered. Keep your phone at hand: the courier may call.",
    "Order {number} is being delivered",
));
const MISSED: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_failed",
    "Order {number} could not be delivered",
    "We could not deliver your order {number} this time. Open the order to see why and what happens next.",
    "Order {number} could not be delivered",
));
const READY: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_ready",
    "Order {number} is ready to collect",
    "Your order {number} is ready at the shop. Bring its number when you come.",
    "Order {number} is ready to collect",
));
const LATE: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_late",
    "Order {number} is late",
    "Your order {number} arrives later than we told you. Open the order to see where it is, or contact the shop if you no longer want it.",
    "Order {number} is late",
));

const MAIL_COMING: MailTemplate = MailTemplate::new(
    "shipping.mail.parcel_in_transit",
    "Order {number} is being delivered",
    "Hello,\n\nYour order {number} is being delivered. Keep your phone at hand: the courier may call.\n",
);
const MAIL_MISSED: MailTemplate = MailTemplate::new(
    "shipping.mail.parcel_failed",
    "Order {number} could not be delivered",
    "Hello,\n\nWe could not deliver your order {number} this time. The mail we sent when you ordered says how to open the order: it shows why and what happens next.\n",
);
const MAIL_READY: MailTemplate = MailTemplate::new(
    "shipping.mail.parcel_ready",
    "Order {number} is ready to collect",
    "Hello,\n\nYour order {number} is ready at the shop. Bring its number when you come.\n",
);
const MAIL_LATE: MailTemplate = MailTemplate::new(
    "shipping.mail.parcel_late",
    "Order {number} is late",
    "Hello,\n\nYour order {number} arrives later than we told you. The mail we sent when you ordered says how to open the order: it shows where it is. Contact the shop if you no longer want it.\n",
);

const STAFF_FAILED: NotificationKind = kind(NotificationTemplate::new(
    "shipping.delivery_failed",
    "Parcel {parcel}: delivery failed",
    "Parcel {parcel} could not be delivered. Arrange another attempt with the buyer, or bring it back.",
    "Parcel {parcel}: delivery failed",
));
const STAFF_BACK: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_back",
    "Parcel {parcel} came back",
    "The carrier says parcel {parcel} is back or lost. Look at the goods and say whether they can be sold again: the order stays open until then.",
    "Parcel {parcel} came back",
));
const STAFF_PROBLEM: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_problem",
    "Parcel {parcel} needs you",
    "Parcel {parcel} and its order do not agree, or the carrier refused it. Open the parcel to see why.",
    "Parcel {parcel} needs you",
));
const STAFF_LATE: NotificationKind = kind(NotificationTemplate::new(
    "shipping.parcel_overdue",
    "Parcel {parcel} is late",
    "Parcel {parcel} should have reached the buyer by now. The buyer was told; ask the carrier.",
    "Parcel {parcel} is late",
));
const STAFF_UNPACKED: NotificationKind = kind(NotificationTemplate::new(
    "shipping.order_overdue",
    "Order {number} is late",
    "The buyer of order {number} should have the goods by now, and it has no parcel to follow. The buyer was told; pack it, or record the delivery when it was sent another way.",
    "Order {number} is late",
));
const STAFF_CASH: NotificationKind = kind(NotificationTemplate::new(
    "shipping.cash_odd",
    "Cash of parcel {parcel} does not match",
    "The cash collected for parcel {parcel} is not what it should be, or it could not be recorded in the order. Compare it with the carrier.",
    "Cash of parcel {parcel} does not match",
));

const STAFF_UNDECIDED: NotificationKind = kind(NotificationTemplate::new(
    "shipping.update_waiting",
    "A message about shipment {code} waits for you",
    "The carrier told something about shipment {code}, perhaps cash it collected, and it is not certain which parcel that is. Correct a code that was typed wrong, or ask the carrier and record it by hand.",
    "A message about shipment {code} waits for you",
));

const KINDS: [NotificationKind; 11] = [
    COMING,
    MISSED,
    READY,
    LATE,
    STAFF_FAILED,
    STAFF_BACK,
    STAFF_PROBLEM,
    STAFF_LATE,
    STAFF_UNPACKED,
    STAFF_CASH,
    STAFF_UNDECIDED,
];

const MOVED: &str = "shipping.parcel_moved";
const PROBLEM: &str = "shipping.parcel_problem";
const IS_LATE: &str = "shipping.parcel_late";
const CASH: &str = "shipping.cash_changed";
const UNPACKED: &str = "shipping.order_overdue";
const UNDECIDED: &str = "shipping.update_undecided";
/// Trang của một đơn (giao diện của `orders`).
const ORDERS_PAGE: &str = "/orders";

struct Teller {
    service: Arc<ShippingService>,
    notifier: Option<Arc<dyn Notifier>>,
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<ShippingService>,
) -> Result<(), Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        for kind in KINDS {
            notifier.declare(kind)?;
        }
    }
    let teller = Arc::new(Teller { service: service.clone(), notifier });
    for event in [MOVED, PROBLEM, IS_LATE, CASH, UNPACKED, UNDECIDED] {
        context.subscribe(Subscription::new(event, teller.clone()))?;
    }
    Ok(())
}

#[autoxide_kernel::async_trait]
impl EventHandler for Teller {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        if event.name == UNPACKED {
            return self.unpacked(tenant, &event.payload).await;
        }
        if event.name == UNDECIDED {
            return self.undecided(tenant, &event.payload).await;
        }
        let after = &event.payload["after"];
        let id = |field: &str| after[field].as_str().and_then(|id| Uuid::parse_str(id).ok());
        if event.name == CASH {
            // Mỗi lần thành lệch một tin; sửa xong rồi lại lệch thì là tin khác. Đang lệch mà hãng báo thêm một số khác nữa cũng vậy: số ghi ở đơn có thể là số sai.
            let before = &event.payload["before"];
            let told = &after["also_told_minor"];
            let other = !told.is_null() && *told != before["also_told_minor"];
            let odd = after["odd"] == true && (before["odd"] != true || other);
            let (Some(parcel), Some(cash), true) = (id("parcel_id"), id("id"), odd) else {
                return Ok(());
            };
            let Some(parcel) = self.parcel(tenant, parcel).await? else { return Ok(()) };
            let (page, key) = (format!("{CASH_PAGE}/{cash}"), event.id.to_string());
            return self
                .tell_staff(tenant, &parcel, STAFF_CASH, SHIPPING_CASH.name(), page, key)
                .await;
        }
        let Some(id) = id("id") else { return Ok(()) };
        let Some(parcel) = self.parcel(tenant, id).await? else { return Ok(()) };
        let page = format!("{PARCELS_PAGE}/{id}");
        let staff = SHIPPING_WRITE.name();
        if event.name == PROBLEM {
            // Đã hết vướng trước khi tin kịp đi.
            if parcel.problem.as_deref() != after["problem"].as_str() {
                return Ok(());
            }
            let key = event.id.to_string();
            return self.tell_staff(tenant, &parcel, STAFF_PROBLEM, staff, page, key).await;
        }
        if event.name == IS_LATE {
            // Vừa tới nơi trước khi tin kịp đi.
            if is_over(&parcel) || status_of(&parcel) == Status::Ready {
                return Ok(());
            }
            let key =
                format!("{id}:{}", parcel.late_told.map(|day| day.to_string()).unwrap_or_default());
            self.tell_buyer(tenant, &parcel, LATE, MAIL_LATE, &key).await?;
            // Kiện này bị huỷ rồi lập kiện khác thì người mua không nghe lại cùng một lời hẹn.
            self.service.orders.told_late(tenant, parcel.order_id).await?;
            return self.tell_staff(tenant, &parcel, STAFF_LATE, staff, page, key).await;
        }
        // Hãng quét kiện ở thêm một kho: vẫn chặng cũ, không có gì mới để báo. Không dựa vào khoá chống trùng của `mail`: thư không đi được thì khoá
        // được nhả, và mỗi lần quét sẽ lại gửi tới địa chỉ hỏng đó.
        let before = &event.payload["before"];
        if ["status", "attempts"].iter().all(|field| before[*field] == after[*field]) {
            return Ok(());
        }
        // Nhiều tin của hãng tới một lúc thì chỉ báo điều còn đúng: không báo "đang giao" cho hàng đã giao.
        if after["status"].as_str() != Some(parcel.status.as_str()) {
            return Ok(());
        }
        let key = format!("{id}:{}:{}", parcel.status, parcel.attempts);
        match status_of(&parcel) {
            Status::InTransit => self.tell_buyer(tenant, &parcel, COMING, MAIL_COMING, &key).await,
            Status::Ready => self.tell_buyer(tenant, &parcel, READY, MAIL_READY, &key).await,
            Status::Failed => {
                self.tell_buyer(tenant, &parcel, MISSED, MAIL_MISSED, &key).await?;
                self.tell_staff(tenant, &parcel, STAFF_FAILED, staff, page, key).await
            }
            Status::Returned | Status::Lost if !parcel.settled && parcel.kind != kind::PICKUP => {
                self.tell_staff(tenant, &parcel, STAFF_BACK, staff, page, key).await
            }
            _ => Ok(()),
        }
    }
}

impl Teller {
    async fn parcel(&self, tenant: &TenantContext, id: Uuid) -> Result<Option<Parcel>, Error> {
        match self.service.read_parcel(tenant, id).await {
            Ok(parcel) => Ok(Some(parcel)),
            Err(error) if is_refusal(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn tell_buyer(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
        kind: NotificationKind,
        mail: MailTemplate,
        key: &str,
    ) -> Result<(), Error> {
        self.tell_buyer_of(tenant, parcel.order_id, kind, mail, key).await
    }

    async fn tell_buyer_of(
        &self,
        tenant: &TenantContext,
        order: Uuid,
        kind: NotificationKind,
        mail: MailTemplate,
        key: &str,
    ) -> Result<(), Error> {
        let known = self.service.orders.orders(tenant, &[order]).await?;
        // Đơn đã huỷ thì người mua không còn chờ gì, dù hàng còn đang trên đường về.
        if known.iter().all(|order| order.status == "cancelled") {
            return Ok(());
        }
        let message = BuyerMessage::new(kind, mail, key);
        match self.service.orders.tell_buyer(tenant, order, message).await {
            Err(error) if error.code() == "orders.order_not_found" => Ok(()),
            other => other,
        }
    }

    /// Đơn quá hẹn mà chưa gói: báo người mua và người gói hàng.
    async fn unpacked(&self, tenant: &TenantContext, payload: &Value) -> Result<(), Error> {
        let id = |field: &str| payload[field].as_str().and_then(|id| Uuid::parse_str(id).ok());
        let (Some(order), Some(org)) = (id("order_id"), id("org_id")) else { return Ok(()) };
        let day = payload["promised_by"].as_str().unwrap_or_default();
        let key = format!("{order}:{day}");
        self.tell_buyer_of(tenant, order, LATE, MAIL_LATE, &key).await?;
        let params = json!({"number": payload["order_number"]});
        let (page, staff) = (format!("{ORDERS_PAGE}/{order}"), SHIPPING_WRITE.name());
        self.tell_holders(tenant, org, STAFF_UNPACKED, staff, params, page, key).await
    }

    /// Tin của hãng chờ người xem quá lâu: báo người sửa được mã của kiện.
    async fn undecided(&self, tenant: &TenantContext, payload: &Value) -> Result<(), Error> {
        let id = payload["update_id"].as_str().and_then(|id| Uuid::parse_str(id).ok());
        let Some(id) = id else { return Ok(()) };
        let read = tenant.db().read_latest();
        let find = read.find::<Update>().filter(Update::ID.eq(id)).filter(long_undecided());
        // Đã đi tiếp trước khi tin kịp đi.
        let Some(row) = find.one().await? else { return Ok(()) };
        let params = json!({"code": row.tracking_key});
        // Mã của event: gửi lại sau khi đã bỏ rồi lại chờ thì là lần báo khác.
        let key = format!("{id}:{}", row.told_at.map_or(0, |at| at.as_unix_micros()));
        let (page, staff) = (UPDATES_PAGE.to_owned(), SHIPPING_WRITE.name());
        self.tell_holders(tenant, row.org_id, STAFF_UNDECIDED, staff, params, page, key).await
    }

    async fn tell_staff(
        &self,
        tenant: &TenantContext,
        parcel: &Parcel,
        kind: NotificationKind,
        permission: &str,
        link: String,
        key: String,
    ) -> Result<(), Error> {
        let params = json!({"parcel": parcel.number});
        self.tell_holders(tenant, parcel.org_id, kind, permission, params, link, key).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn tell_holders(
        &self,
        tenant: &TenantContext,
        org: Uuid,
        kind: NotificationKind,
        permission: &str,
        params: Value,
        link: String,
        key: String,
    ) -> Result<(), Error> {
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let to = Recipient::Holders(HolderGroup::new(permission, org));
        let message = Notification::new(kind.key(), to, params, key).link(link);
        match notifier.notify(tenant.id(), message).await {
            // Server không có module liệt kê được người giữ quyền, hay một nút quá đông: chạy lại cũng vậy.
            Err(error)
                if matches!(
                    error.code(),
                    "notifications.group_unavailable" | "notifications.group_too_large"
                ) =>
            {
                tracing::warn!(
                    code = error.code(),
                    kind = kind.key(),
                    "nobody was told about a parcel"
                );
                Ok(())
            }
            other => other.map(drop),
        }
    }
}
