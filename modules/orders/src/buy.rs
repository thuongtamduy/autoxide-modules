//! Ghép giỏ, lần mua và việc đặt hàng cho ba chỗ gọi: website xem trước, website đặt, nhân viên nhập đơn hộ. Không chỗ nào nhận giá từ ngoài.

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::TenantContext;
use modules_common::{caller::own_session, scope};
use uuid::Uuid;

use crate::api::{Guesser, Typist};
use crate::cart::{Buyer, Owner};
use crate::checkout::{Placed, Ticket};
use crate::entity::channel;
use crate::errors::cart_empty;
use crate::permissions::{ORDERS_DISCOUNT, ORDERS_WRITE};
use crate::points;
use crate::pricing::{LINES_MAX, Place, QUANTITY_MAX};
use crate::purchase::{ByHand, Choices, Order, Purchase};
use crate::service::{OrderService, Who};
use crate::text::{self, NOTE_MAX};

/// Lệnh đặt hàng của người mua.
#[derive(Clone)]
pub(crate) struct Checkout {
    /// Khoá của lần đặt: gửi lại cùng khoá không đặt lần hai.
    pub key: String,
    pub choices: Choices,
    /// Tổng tiền người mua đã thấy. Khác tổng tính lúc này thì từ chối: không ai trả một số họ chưa thấy.
    pub expected_total_minor: i64,
    /// Băm của cả request.
    pub asked: String,
}

/// Đơn nhân viên nhập.
#[derive(Clone)]
pub(crate) struct Entered {
    pub key: String,
    pub org_id: Option<Uuid>,
    pub customer_id: Option<Uuid>,
    pub lines: Vec<(Uuid, i64)>,
    pub choices: Choices,
    pub by_hand: ByHand,
    pub staff_note: Option<String>,
    pub expected_total_minor: Option<i64>,
    pub asked: String,
}

text::hides_personal_data!(Checkout);
text::hides_personal_data!(Entered);

/// So với tổng người đặt đã thấy.
fn same_total(purchase: &Purchase, expected: i64) -> Result<(), Error> {
    let now = purchase.totals.as_ref().map(|totals| totals.total_minor).unwrap_or_default();
    if now == expected {
        return Ok(());
    }
    Err(Error::conflict(
        "orders.total_changed",
        "The total is now {total}: a price, a discount or the delivery fee changed. Show it to the buyer and send the order again with it.",
    )
    .with_param("total", now))
}

fn checked_key(field: &str, raw: &str) -> Result<String, Error> {
    let mut problems = Vec::new();
    let key = text::key(field, raw, &mut problems);
    text::finish(problems)?;
    Ok(key)
}

impl OrderService {
    /// Giỏ `owner` sẽ thành đơn thế nào với các lựa chọn `choices`. Thiếu lựa chọn nào thì thôi, chưa phải lỗi.
    pub(crate) async fn quote(
        &self,
        tenant: &TenantContext,
        place: &Place,
        owner: Option<&Owner>,
        choices: &Choices,
        guesser: Guesser<'_>,
    ) -> Result<Purchase, Error> {
        let (_, lines) = self.cart_lines(tenant, place, owner).await?;
        let wanted: Vec<(Uuid, i64)> =
            lines.iter().map(|line| (line.variant_id, line.quantity)).collect();
        let buyer = &self.buyer_of(tenant, owner).await?;
        let (locale, preview) = (choices.locale.as_deref(), true);
        let order = Order {
            place,
            buyer,
            wanted: &wanted,
            choices,
            by_hand: None,
            in_person: false,
            locale,
            guesser,
            preview,
        };
        self.purchase(tenant, order).await
    }

    /// Đặt mọi thứ trong giỏ.
    pub(crate) async fn checkout(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        place: &Place,
        owner: Option<&Owner>,
        input: &Checkout,
        guesser: Guesser<'_>,
    ) -> Result<Placed, Error> {
        let key = checked_key("checkout_key", &input.key)?;
        let owner = owner.ok_or_else(cart_empty)?;
        let (cart, _) = self.cart_lines(tenant, place, Some(owner)).await?;
        let buyer = &self.buyer_of(tenant, Some(owner)).await?;
        let (user_id, space) = match owner {
            Owner::Account(user) => (Some(*user), format!("user:{}:{user}", tenant.id())),
            Owner::Session(hash) => (None, format!("cart:{hash}")),
        };
        let ticket = Ticket {
            org_id: place.org_id,
            channel: channel::WEBSITE,
            user_id,
            customer_id: buyer.customer.as_ref().map(|customer| customer.id),
            cart_id: cart.map(|cart| cart.id),
            space,
            key,
            asked: input.asked.clone(),
            staff_note: None,
        };
        // Người mua đăng nhập thì ghi tên họ; máy chủ website gọi hộ khách vãng lai thì người đặt vẫn là khách vãng lai.
        let who = Who::buyer(principal.filter(|principal| own_session(principal).is_some()));
        let make = move || async move {
            // Đọc giỏ ở đây chứ không ở ngoài: lệnh gửi lại sau khi đơn đã thành thì giỏ đã trống mà vẫn phải trả về đơn cũ.
            let (_, lines) = self.cart_lines(tenant, place, Some(owner)).await?;
            if lines.is_empty() {
                return Err(cart_empty());
            }
            let wanted: Vec<(Uuid, i64)> =
                lines.iter().map(|line| (line.variant_id, line.quantity)).collect();
            let choices = &input.choices;
            let (locale, preview) = (choices.locale.as_deref(), false);
            let order = Order {
                place,
                buyer,
                wanted: &wanted,
                choices,
                by_hand: None,
                in_person: false,
                locale,
                guesser,
                preview,
            };
            let purchase = self.purchase(tenant, order).await?;
            same_total(&purchase, input.expected_total_minor)?;
            Ok(purchase)
        };
        self.place_order(tenant, &who, &ticket, make).await
    }

    /// Nhân viên nhập đơn hộ người mua. Đơn có khách thì tính giá nhóm của khách đó, và hiện trong trang của họ.
    pub(crate) async fn enter_order(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        input: &Entered,
    ) -> Result<Placed, Error> {
        let read = tenant.db().read_latest();
        let org = match input.org_id {
            Some(org) => org,
            None => principal.default_unit(&read, &ORDERS_WRITE).await?.as_uuid(),
        };
        principal.require_at(&read, &ORDERS_WRITE, scope::target(org)).await?;
        if input.by_hand != ByHand::default() {
            principal.require_at(&read, &ORDERS_DISCOUNT, scope::target(org)).await?;
        }
        let key = checked_key("key", &input.key)?;
        let mut problems = Vec::new();
        let raw = input.staff_note.as_deref();
        let staff_note = text::note("staff_note", raw, NOTE_MAX, &mut problems);
        check_lines(&input.lines, &mut problems);
        text::finish(problems)?;
        let buyer = match input.customer_id {
            None => Buyer::default(),
            Some(id) => {
                let customer = self.customers.customers(tenant, &[id]).await?.remove(&id);
                let customer = customer.ok_or_else(no_such_customer)?;
                let unit = customer.org_id.as_uuid();
                // Đơn cho thấy tên, liên hệ của khách: người nhập phải xem được khách đó, hay làm đơn ở chính nơi giữ khách. Không thì như không có khách này.
                let known = scope::allows(principal, &read, &customers::api::READ, unit).await?
                    || scope::allows(principal, &read, &ORDERS_WRITE, unit).await?;
                if !known {
                    return Err(no_such_customer());
                }
                if input.choices.points.is_some_and(|points| points > 0) {
                    points::may_spend(principal, tenant, unit).await?;
                }
                Buyer { user_id: customer.user_id, customer: Some(customer) }
            }
        };
        let units = (org != scope::root(tenant)).then_some(scope::chain(&read, tenant, org).await?);
        let place = &Place { org_id: org, units };
        let buyer = &buyer;
        let ticket = Ticket {
            org_id: org,
            channel: channel::STAFF,
            user_id: buyer.user_id,
            customer_id: buyer.customer.as_ref().map(|customer| customer.id),
            cart_id: None,
            space: format!("staff:{org}"),
            key,
            asked: input.asked.clone(),
            staff_note,
        };
        let who = Who::staff(principal);
        let in_person = modules_common::caller::own_session(principal).is_some();
        let typist = Typist::of(principal);
        let guesser = typist.guesser(None);
        let make = move || async move {
            let choices = &input.choices;
            let order = Order {
                place,
                buyer,
                wanted: &input.lines,
                choices,
                by_hand: Some(&input.by_hand),
                in_person,
                locale: choices.locale.as_deref(),
                guesser,
                preview: false,
            };
            let purchase = self.purchase(tenant, order).await?;
            if let Some(expected) = input.expected_total_minor {
                same_total(&purchase, expected)?;
            }
            Ok(purchase)
        };
        self.place_order(tenant, &who, &ticket, make).await
    }
}

fn no_such_customer() -> Error {
    Error::validation(vec![FieldError::new("customer_id", "not_found", "is not a customer")])
}

fn check_lines(lines: &[(Uuid, i64)], problems: &mut Vec<FieldError>) {
    if lines.is_empty() || lines.len() > LINES_MAX {
        let problem = FieldError::new("lines", "length", "must have 1 to {max} lines");
        problems.push(problem.with_param("max", LINES_MAX));
        return;
    }
    for (at, (id, quantity)) in lines.iter().enumerate() {
        text::range(&format!("lines.{at}.quantity"), *quantity, 1, QUANTITY_MAX, problems);
        if lines[..at].iter().any(|(before, _)| before == id) {
            let field = format!("lines.{at}.variant_id");
            problems.push(FieldError::new(field, "duplicate", "is in this order twice"));
        }
    }
}

/// Băm của thứ đã xin, để cùng khoá mà xin thứ khác thì biết.
pub(crate) fn asked(input: &impl serde::Serialize) -> Result<String, Error> {
    Ok(sha256(&serde_json::to_string(input).map_err(Error::internal)?))
}
