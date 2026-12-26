//! Báo cửa hàng và người mua, sau khi việc đã xong (nghe event, không gửi trong transaction của đơn).
//!
//! - **Cửa hàng** (module `notifications` của core, "nếu có"): đơn mới gộp theo khung [`WINDOW`] cho người có `orders.write`; đơn thiếu hàng và yêu cầu trả hàng thì báo
//!   từng cái, vì mỗi cái cần một người quyết.
//! - **Người mua có tài khoản:** cũng qua `notifications`, theo tuỳ chọn nhận tin của họ.
//! - **Khách vãng lai:** thư qua module `mail`. Chỉ thư đầu tiên mang mã mở đơn, và chỉ gửi tới email họ gõ trên chính đơn đó; mã không vào sổ gửi thông báo, nơi nhân viên đọc
//!   được.
//!
//! Tin chỉ có số đơn và con số: không tên, không địa chỉ, không tên hàng.

use std::collections::BTreeMap;
use std::sync::Arc;

use autoxide_kernel::db::{Queries as _, count};
use autoxide_kernel::error::{Error, ErrorKind};
use autoxide_kernel::event::{Delivered, EventHandler, Subscription};
use autoxide_kernel::i18n::{Language, Translations};
use autoxide_kernel::job::{
    EnqueueOptions, Job, JobContext, JobHandler, JobQueue, JobRegistration,
};
use autoxide_kernel::mail::{MailTemplate, Mailer};
use autoxide_kernel::module::StartContext;
use autoxide_kernel::tenancy::{SiteLinks, TenantContext, TenantSetting};
use autoxide_kernel::time::{Duration, Timestamp};
use autoxide_notifications::api::{
    Category, Channel, HolderGroup, HolderUnits, MAX_UNITS, Notification, NotificationKind,
    NotificationTemplate, Notifier, Recipient, UnitShare,
};
use modules_common::parts::Parts;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::entity::{Order, Return, return_status, status};
use crate::permissions::{ORDERS_RETURNS_MANAGE, ORDERS_WRITE};
use crate::read::placed;
use crate::service::OrderService;

/// Gộp đơn mới trong chừng này thành một tin.
const WINDOW: Duration = Duration::from_mins(5);
const SLACK: Duration = Duration::from_mins(1);

const BOTH: &[Channel] = &[Channel::InApp, Channel::Email];

/// Trang của giao diện mở từ thông báo (`docs/DECISIONS.md`).
const ORDERS_PAGE: &str = "/orders";
const RETURNS_PAGE: &str = "/orders/returns";
const MY_ORDERS_PAGE: &str = "/account/orders";

const NUMBER: &str = "{number}";
const KEY: &str = "{key}";

/// Trang xem đơn của khách vãng lai. `TenantSetting::link`: core chỉ nhận địa chỉ `https` trên tên miền của chính khách thuê, nên mã mở đơn không bị đưa đi nơi khác.
pub(crate) const GUEST_LINK: TenantSetting = TenantSetting::link(
    "orders.link.guest_order",
    "Page of the website where a buyer without an account sees an order, with `{number}` and `{key}` where they go, e.g. \
     `https://shop.example/order?number={number}#key={key}`. The page sends both to `POST /api/v1/orders/guest/view`. Without it the \
     mail gives the number and the key as text.",
    &[NUMBER, KEY],
);

const fn kind(template: NotificationTemplate) -> NotificationKind {
    NotificationKind::new(Category::Transactional, BOTH, template).server_only()
}

pub(crate) const NEW_ORDERS: NotificationKind = kind(NotificationTemplate::new(
    "orders.new_orders",
    "New orders: {count}",
    "{count} new orders wait for your shop. Open the list of orders to accept or refuse them.",
    "New orders: {count}",
));
pub(crate) const STOCK_SHORT: NotificationKind = kind(NotificationTemplate::new(
    "orders.stock_short",
    "Order {number} lacks goods",
    "The goods of order {number} are no longer held and there are not enough in stock. Hold them again when they arrive, or cancel the order.",
    "Order {number} lacks goods",
));
pub(crate) const RETURN_REQUESTED: NotificationKind = kind(NotificationTemplate::new(
    "orders.return_requested",
    "A buyer wants to return goods of order {number}",
    "The buyer of order {number} asked to return goods. Open the return to approve or refuse it.",
    "Return asked for order {number}",
));
const PLACED: NotificationKind = kind(NotificationTemplate::new(
    "orders.order_placed",
    "We received your order {number}",
    "We received your order {number}. This is not yet an acceptance: we tell you when the shop accepts it.",
    "We received your order {number}",
));
const CONFIRMED: NotificationKind = kind(NotificationTemplate::new(
    "orders.order_confirmed",
    "Order {number} is accepted",
    "The shop accepted your order {number}. You can read it, and everything agreed, in your account.",
    "Order {number} is accepted",
));
const SHIPPED: NotificationKind = kind(NotificationTemplate::new(
    "orders.order_shipped",
    "Order {number} is on its way",
    "Your order {number} was handed to the carrier.",
    "Order {number} is on its way",
));
const DELIVERED: NotificationKind = kind(NotificationTemplate::new(
    "orders.order_delivered",
    "Order {number} was delivered",
    "Your order {number} was delivered. If something is wrong with it, ask for a return in your account.",
    "Order {number} was delivered",
));
const CANCELLED: NotificationKind = kind(NotificationTemplate::new(
    "orders.order_cancelled",
    "Order {number} was cancelled",
    "Your order {number} was cancelled. If you already paid, the shop gives the money back.",
    "Order {number} was cancelled",
));
const RETURN_ANSWERED: NotificationKind = kind(NotificationTemplate::new(
    "orders.return_answered",
    "Your return of order {number} was answered",
    "The shop answered your return of order {number}. Open the order to read the answer.",
    "Your return of order {number} was answered",
));

const MAIL_PLACED: MailTemplate = MailTemplate::new(
    "orders.mail.order_placed",
    "We received your order {number}",
    "Hello,\n\nWe received your order {number}. This is not yet an acceptance: we write to you when the shop accepts it.\n\nSee the order, cancel it or ask for a return here:\n{link}\n\nKeep this mail for yourself: whoever has it can see and cancel the order.\n",
);
const MAIL_PLACED_KEY: MailTemplate = MailTemplate::new(
    "orders.mail.order_placed_key",
    "We received your order {number}",
    "Hello,\n\nWe received your order {number}. This is not yet an acceptance: we write to you when the shop accepts it.\n\nTo see the order on the website, enter its number and this key:\n{key}\n\nKeep this mail for yourself: whoever has it can see and cancel the order.\n",
);
const MAIL_MOVED: MailTemplate = MailTemplate::new(
    "orders.mail.order_moved",
    "How to open your order {number}",
    "Hello,\n\nThe shop that has your order {number} is now separate from the one where you have your account, so your account no longer shows it.\n\nSee the order, cancel it or ask for a return here:\n{link}\n\nKeep this mail for yourself: whoever has it can see and cancel the order.\n",
);
const MAIL_MOVED_KEY: MailTemplate = MailTemplate::new(
    "orders.mail.order_moved_key",
    "How to open your order {number}",
    "Hello,\n\nThe shop that has your order {number} is now separate from the one where you have your account, so your account no longer shows it.\n\nTo see the order on the website, enter its number and this key:\n{key}\n\nKeep this mail for yourself: whoever has it can see and cancel the order.\n",
);
const MAIL_CONFIRMED: MailTemplate = MailTemplate::new(
    "orders.mail.order_confirmed",
    "Order {number} is accepted",
    "Hello,\n\nThe shop accepted your order {number}. The mail we sent when you ordered says how to see it.\n",
);
const MAIL_SHIPPED: MailTemplate = MailTemplate::new(
    "orders.mail.order_shipped",
    "Order {number} is on its way",
    "Hello,\n\nYour order {number} was handed to the carrier. The mail we sent when you ordered says how to see it.\n",
);
const MAIL_DELIVERED: MailTemplate = MailTemplate::new(
    "orders.mail.order_delivered",
    "Order {number} was delivered",
    "Hello,\n\nYour order {number} was delivered. If something is wrong with it, ask for a return: the mail we sent when you ordered says how to open the order.\n",
);
const MAIL_CANCELLED: MailTemplate = MailTemplate::new(
    "orders.mail.order_cancelled",
    "Order {number} was cancelled",
    "Hello,\n\nYour order {number} was cancelled. If you already paid, the shop gives the money back.\n",
);
const MAIL_RETURN_ANSWERED: MailTemplate = MailTemplate::new(
    "orders.mail.return_answered",
    "Your return of order {number} was answered",
    "Hello,\n\nThe shop answered your return of order {number}. The mail we sent when you ordered says how to open the order and read the answer.\n",
);

const KINDS: [NotificationKind; 9] = [
    NEW_ORDERS,
    STOCK_SHORT,
    RETURN_REQUESTED,
    PLACED,
    CONFIRMED,
    SHIPPED,
    DELIVERED,
    CANCELLED,
    RETURN_ANSWERED,
];

/// Event nghe → tin cho người mua (thông báo, thư).
const STEPS: [(&str, NotificationKind, MailTemplate); 5] = [
    ("orders.order_placed", PLACED, MAIL_PLACED),
    ("orders.order_confirmed", CONFIRMED, MAIL_CONFIRMED),
    ("orders.order_shipped", SHIPPED, MAIL_SHIPPED),
    ("orders.order_delivered", DELIVERED, MAIL_DELIVERED),
    ("orders.order_cancelled", CANCELLED, MAIL_CANCELLED),
];
/// Mã lỗi của `notifications` khi khách này không có tài khoản đó.
pub(crate) const NOBODY: &str = "notifications.recipient_unknown";
const SHORT_EVENT: &str = "orders.stock_short";
const RETURN_EVENT: &str = "orders.return_changed";

/// Hết khung bắt đầu lúc `from` thì báo đơn mới.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct TellNew {
    from: Timestamp,
}

impl Job for TellNew {
    const KIND: &'static str = "orders.tell_new";
}

pub(crate) struct Teller {
    service: Arc<OrderService>,
    notifier: Option<Arc<dyn Notifier>>,
    mailer: Arc<dyn Mailer>,
    links: SiteLinks,
    translations: Translations,
    jobs: JobQueue,
}

pub(crate) fn start(
    context: &mut StartContext<'_>,
    service: &Arc<OrderService>,
) -> Result<Arc<Teller>, Error> {
    let notifier = context.optional::<dyn Notifier>()?;
    if let Some(notifier) = &notifier {
        for kind in KINDS {
            notifier.declare(kind)?;
        }
    }
    let teller = Arc::new(Teller {
        service: service.clone(),
        notifier,
        mailer: context.require::<dyn Mailer>()?,
        links: (*context.require::<SiteLinks>()?).clone(),
        translations: context.translations().clone(),
        jobs: context.kernel()?,
    });
    for (event, ..) in STEPS {
        context.subscribe(Subscription::new(event, teller.clone()))?;
    }
    context.subscribe(Subscription::new(SHORT_EVENT, teller.clone()))?;
    context.subscribe(Subscription::new(RETURN_EVENT, teller.clone()))?;
    context.job(JobRegistration::new(TellNew::KIND, teller.clone()))?;
    Ok(teller)
}

/// ID ở `after` của một event kể trước và sau.
fn subject(event: &Delivered, field: &str) -> Option<Uuid> {
    event.payload["after"][field].as_str().and_then(|id| Uuid::parse_str(id).ok())
}

#[autoxide_kernel::async_trait]
impl EventHandler for Teller {
    async fn handle(&self, event: &Delivered) -> Result<(), Error> {
        let tenant = &event.tenant;
        if event.name == RETURN_EVENT {
            return self.tell_return(tenant, event).await;
        }
        let Some(id) = subject(event, "id") else { return Ok(()) };
        let Some(order) = self.service.read_order(tenant, id).await? else { return Ok(()) };
        if event.name == SHORT_EVENT {
            let link = format!("{ORDERS_PAGE}/{id}");
            // Thiếu, giữ lại được, rồi lại thiếu: mỗi lần một tin.
            let key = format!("{id}:{}", order.hold_attempt);
            return self
                .tell_staff(tenant, &order, STOCK_SHORT, ORDERS_WRITE.name(), link, key)
                .await;
        }
        if event.name == "orders.order_placed" {
            self.plan_new(tenant, event.occurred_at).await?;
        }
        let Some((_, kind, mail)) = STEPS.iter().find(|(name, ..)| *name == event.name) else {
            return Ok(());
        };
        // Hàng người mua tự tới lấy thì không có vận chuyển nào để báo.
        if event.name == "orders.order_shipped" && order.pickup {
            return Ok(());
        }
        self.tell_buyer(tenant, &order, *kind, *mail, &id.to_string()).await
    }
}

impl Teller {
    async fn plan_new(&self, tenant: &TenantContext, at: Timestamp) -> Result<(), Error> {
        if self.notifier.is_none() {
            return Ok(());
        }
        let window = WINDOW.as_secs();
        let from = at.as_unix_seconds().div_euclid(window) * window;
        let from = Timestamp::from_unix_seconds(from)
            .ok_or_else(|| Error::internal("the time of an event is out of range"))?;
        let key = format!("{}:{}", TellNew::KIND, from.as_unix_seconds());
        let options = EnqueueOptions::default().run_at(from + WINDOW + SLACK).unique_key(key);
        let transaction = tenant.db().begin_write().await?;
        self.jobs.enqueue(&transaction, tenant, &TellNew { from }, options).await?;
        transaction.commit().await
    }

    async fn tell_staff(
        &self,
        tenant: &TenantContext,
        order: &Order,
        kind: NotificationKind,
        permission: &str,
        link: String,
        key: String,
    ) -> Result<(), Error> {
        let Some(notifier) = &self.notifier else { return Ok(()) };
        let to = Recipient::Holders(HolderGroup::new(permission, order.org_id));
        let params = serde_json::json!({"number": order.number});
        let message = Notification::new(kind.key(), to, params, key).link(link);
        settled(notifier.notify(tenant.id(), message).await.map(drop), kind)
    }

    async fn tell_return(&self, tenant: &TenantContext, event: &Delivered) -> Result<(), Error> {
        let Some(id) = subject(event, "id") else { return Ok(()) };
        let read = tenant.db().read_latest();
        let Some(back) = read.find::<Return>().filter(Return::ID.eq(id)).one().await? else {
            return Ok(());
        };
        let Some(order) = self.service.read_order(tenant, back.order_id).await? else {
            return Ok(());
        };
        let said = event.payload["after"]["status"].as_str().unwrap_or_default();
        match said {
            return_status::REQUESTED if back.by_buyer => {
                let (link, key) = (format!("{RETURNS_PAGE}/{id}"), id.to_string());
                let permission = ORDERS_RETURNS_MANAGE.name();
                self.tell_staff(tenant, &order, RETURN_REQUESTED, permission, link, key).await
            }
            return_status::APPROVED | return_status::REJECTED => {
                let key = format!("{id}:{said}");
                let (kind, mail) = (RETURN_ANSWERED, MAIL_RETURN_ANSWERED);
                self.tell_buyer(tenant, &order, kind, mail, &key).await
            }
            _ => Ok(()),
        }
    }

    /// Tài khoản thì thông báo, khách vãng lai có email thì thư. Không có đường nào thì thôi: họ vẫn mở được đơn bằng mã đã nhận lúc đặt.
    pub(crate) async fn tell_buyer(
        &self,
        tenant: &TenantContext,
        order: &Order,
        kind: NotificationKind,
        mail: MailTemplate,
        key: &str,
    ) -> Result<(), Error> {
        let number = order.number.clone().unwrap_or_default();
        if let Some(user) = order.user_id {
            let Some(notifier) = &self.notifier else { return Ok(()) };
            let params = serde_json::json!({"number": number});
            let to = Recipient::User(user);
            let message = Notification::new(kind.key(), to, params, key);
            let message = message.link(format!("{MY_ORDERS_PAGE}/{}", order.id));
            let told = notifier.notify(tenant.id(), message).await.map(drop);
            if !told.as_ref().is_err_and(|error| error.code() == NOBODY) {
                return settled(told, kind);
            }
            // Đơn đã sang khách này mà tài khoản thì không: từ nay mở bằng số và mã, như đơn của khách vãng lai.
            let order = &self.service.open_by_secret(tenant, order, user).await?;
            self.write_to_buyer(tenant, order, MAIL_MOVED, &order.id.to_string()).await?;
            return self.write_to_buyer(tenant, order, mail, key).await;
        }
        self.write_to_buyer(tenant, order, mail, key).await
    }

    async fn write_to_buyer(
        &self,
        tenant: &TenantContext,
        order: &Order,
        mail: MailTemplate,
        key: &str,
    ) -> Result<(), Error> {
        let number = order.number.clone().unwrap_or_default();
        let Some(to) = &order.buyer_email else { return Ok(()) };
        let language = order.locale.as_deref().and_then(Language::from_tag);
        let language = language.unwrap_or(Language::Vi);
        let (mut template, mut link, mut secret) = (mail, String::new(), String::new());
        let by_key = [(MAIL_PLACED, MAIL_PLACED_KEY), (MAIL_MOVED, MAIL_MOVED_KEY)];
        if let Some((_, with_key)) = by_key.into_iter().find(|(linked, _)| *linked == mail) {
            let Some(raw) = self.service.secret_of(tenant, order).await? else { return Ok(()) };
            match self.links.link(tenant, &GUEST_LINK, None).await? {
                Some(page) => link = page.replace(NUMBER, &number).replace(KEY, &raw),
                None => (template, secret) = (with_key, raw),
            }
        }
        let params = [("number", number.as_str()), ("link", &link), ("key", &secret)];
        let mail = template.mail(to, &self.translations, language, &params);
        let mail = mail.dedupe_key(format!("{}:{key}", template.key()));
        match self.mailer.send(tenant, mail).await {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::Validation => {
                // Chỉ tên trường: câu lỗi có thể nhắc lại địa chỉ.
                let fields: Vec<&str> =
                    error.fields().iter().map(|one| one.field.as_str()).collect();
                tracing::warn!(?fields, "a mail about an order was refused by the mail module");
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
}

/// Server không có module liệt kê được người giữ quyền, hay một nút quá đông: chạy lại cũng vậy.
fn settled(result: Result<(), Error>, kind: NotificationKind) -> Result<(), Error> {
    match result {
        Err(error)
            if matches!(
                error.code(),
                "notifications.group_unavailable" | "notifications.group_too_large"
            ) =>
        {
            tracing::warn!(
                code = error.code(),
                kind = kind.key(),
                "nobody was told about an order"
            );
            Ok(())
        }
        other => other,
    }
}

/// Số đơn mới còn chờ, theo nút, trong những đơn đặt ở khung bắt đầu lúc `from`. Đơn đã xử lý trong lúc chờ gửi thì không kể.
async fn still_new(tenant: &TenantContext, from: Timestamp) -> Result<BTreeMap<Uuid, i64>, Error> {
    let read = tenant.db().read_latest();
    let find = read.find::<Order>().filter(placed());
    let find = find
        .filter(Order::PLACED_AT.gte(Some(from)))
        .filter(Order::PLACED_AT.lt(Some(from + WINDOW)))
        .filter(Order::STATUS.eq(status::PENDING.to_owned()));
    let rows = find.select((Order::ORG_ID, count::<Order>())).group_by(Order::ORG_ID);
    Ok(rows.all().await?.into_iter().collect())
}

#[autoxide_kernel::async_trait]
impl JobHandler for Teller {
    async fn run(&self, job: &JobContext) -> Result<(), Error> {
        let (Some(notifier), Some(tenant)) = (&self.notifier, &job.tenant) else { return Ok(()) };
        let TellNew { from } =
            serde_json::from_value(job.payload.clone()).map_err(Error::internal)?;
        let mut shares: Vec<(Uuid, i64)> = still_new(tenant, from).await?.into_iter().collect();
        let read = tenant.db().read_latest();
        let units = shares.iter().map(|(unit, _)| *unit);
        let here = modules_common::scope::standing(&read, tenant, units).await?;
        shares.retain(|(unit, _)| here.contains(unit));
        let mut parts = Parts::new(&shares, MAX_UNITS);
        while let Some(part) = parts.next_part() {
            let mut people = HolderUnits::new(ORDERS_WRITE.name());
            for (unit, count) in &part.items {
                let link = format!("{ORDERS_PAGE}?org_id={unit}&status=pending");
                people = people.unit(UnitShare::new(*unit).number("count", *count).link(link));
            }
            let key = format!("{}:{}", from.as_unix_seconds(), part.name);
            let to = Recipient::HoldersAcross(people);
            let message = Notification::new(NEW_ORDERS.key(), to, serde_json::json!({}), key);
            let message = message.link(format!("{ORDERS_PAGE}?status=pending"));
            let sent = notifier.notify(tenant.id(), message).await.map(drop);
            if let Err(error) = &sent
                && error.code() == "notifications.group_too_large"
                && parts.halve(&part)
            {
                continue;
            }
            settled(sent, NEW_ORDERS)?;
        }
        Ok(())
    }
}
