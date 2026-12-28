//! Giỏ hàng và đặt hàng trên website, không cần đăng nhập. Người đang đăng nhập có giỏ của tài khoản; người khác mở giỏ bằng `cart_key` máy chủ cấp một lần.

use std::sync::Arc;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::{
    ClientInfo, NoStore, Params, Query, Routes, Schema, State, ValidJson, Validate, endpoint,
};
use autoxide_kernel::response::{Data, Problem};
use autoxide_kernel::routes;
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use customers::api::PointsOffer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Shopfront;
use super::views::{MyOrderResponse, OrderTaxRateResponse, by_rate, my_view};
use crate::buy::{Checkout, asked};
use crate::cart::{CartView, Owner, owner};
use crate::limits::{Limited, typist};
use crate::pricing::{Place, PricedLine};
use crate::purchase::{Choices, Destination, Purchase};
use crate::read::account;
use crate::totals::Totals;

pub(super) fn routes(state: Arc<Shopfront>) -> Routes {
    routes![view_cart, set_cart_line, merge_cart, quote_checkout, check_out].with_state(state)
}

/// Which website.
#[derive(Debug, Deserialize, Params)]
#[into_params(parameter_in = Query)]
pub(crate) struct SiteQuery {
    /// Key of the website (tenant setting `content.sites`). Omitted: the website of the domain the request came through, when that domain is
    /// attached to a unit; else the whole tenant.
    site: Option<String>,
}

/// Which cart to show.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ViewCartRequest {
    /// Key of the cart of somebody who is not signed in. Omitted: the cart of the signed-in person.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    cart_key: Option<String>,
    /// Language of the product names, such as `vi`.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// A change of the cart. Prices are never sent: the server takes them from the price list.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SetCartLineRequest {
    /// Key of the cart of somebody who is not signed in. Omitted, or no longer known: a new cart, and its key is in the answer.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    cart_key: Option<String>,
    variant_id: Uuid,
    /// The quantity to have; 0 takes the line out. With `add`: how many more.
    #[schema(minimum = 0, example = 1)]
    quantity: i64,
    /// `true`: add to what is there. Not safe to send twice. Default `false`.
    add: Option<bool>,
    /// Language of the product names, such as `vi`.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// The cart to add to the one of the signed-in person.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct MergeCartRequest {
    /// Key of the cart from before signing in.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    cart_key: String,
    /// Language of the product names, such as `vi`.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// Where to deliver: `saved_id`, or `province_code`, `commune_code` and `line`. For a price only, `province_code` is enough.
#[derive(Debug, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliverToRequest {
    /// An address the customer saved in their profile.
    pub(crate) saved_id: Option<Uuid>,
    /// Omitted: the buyer.
    pub(crate) recipient_name: Option<String>,
    /// Omitted: the phone number of the buyer.
    pub(crate) recipient_phone: Option<String>,
    /// Codes of the units in force today, from the `address` endpoints.
    #[schema(example = "01")]
    pub(crate) province_code: Option<String>,
    #[schema(example = "00004")]
    pub(crate) commune_code: Option<String>,
    /// House number and street, at most 300 characters.
    #[schema(example = "12 Trang Tien")]
    pub(crate) line: Option<String>,
}

impl From<DeliverToRequest> for Destination {
    fn from(to: DeliverToRequest) -> Self {
        match to.saved_id {
            Some(id) => Destination::Saved(id),
            None => Destination::New {
                recipient_name: to.recipient_name,
                recipient_phone: to.recipient_phone,
                province_code: to.province_code.unwrap_or_default(),
                commune_code: to.commune_code.unwrap_or_default(),
                line: to.line.unwrap_or_default(),
            },
        }
    }
}

/// What the buyer chose so far; everything can still be missing.
#[derive(Debug, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct QuoteCheckoutRequest {
    /// Key of the cart of somebody who is not signed in.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    cart_key: Option<String>,
    #[schema(inline)]
    address: Option<DeliverToRequest>,
    /// `code` of one of the `shipping_methods` of a quote.
    shipping_method: Option<String>,
    /// One of the `payment_methods` of a quote.
    payment_method: Option<String>,
    /// At most 10.
    discount_codes: Option<Vec<String>>,
    /// Points of the loyalty programme the signed-in buyer wants to use. More than possible: as many as possible.
    points: Option<i64>,
    /// Language of the product names, such as `vi`.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// An order. It buys everything in the cart.
// `Serialize`: băm cả lệnh để biết cùng một khoá mà xin thứ khác. Khoá giỏ không nằm trong băm vì đã là tên của người đặt.
#[derive(Debug, Serialize, Deserialize, Validate, Schema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckOutRequest {
    /// Key of the cart of somebody who is not signed in.
    #[validate(length(max = 200))]
    #[schema(write_only)]
    #[serde(skip_serializing)]
    cart_key: Option<String>,
    /// Your own key of this order, 1 to 100 letters, digits, `-`, `_`, `.` and `:`. Sending the same again gives the same order, never a
    /// second one: make a new key only for a new order.
    #[schema(example = "7c1f0a5e-order-1")]
    checkout_key: String,
    /// `total_minor` of the quote the buyer saw. When the total is another one by now, nothing is ordered.
    #[schema(example = 555500)]
    expected_total_minor: i64,
    /// Omitted: the name in the profile of the signed-in customer.
    name: Option<String>,
    /// An email address or a phone number is needed. The confirmation goes to the email address.
    email: Option<String>,
    phone: Option<String>,
    /// Needed when something has to be delivered, and when `address_required` of the quote is `true`: then, for goods the buyer fetches, it is
    /// where the buyer lives.
    #[schema(inline)]
    address: Option<DeliverToRequest>,
    /// `code` of one of the `shipping_methods` of the quote; needed when there are goods.
    shipping_method: Option<String>,
    /// One of the `payment_methods` of the quote.
    #[schema(example = "cod")]
    payment_method: String,
    /// At most 10.
    discount_codes: Option<Vec<String>>,
    /// Points of the loyalty programme to use, as `points.used` of the quote.
    // Vắng mặt thì không vào băm: lệnh gửi lại qua một lần nâng cấp vẫn là chính nó.
    #[serde(skip_serializing_if = "Option::is_none")]
    points: Option<i64>,
    /// For the shop, at most 1000 characters.
    note: Option<String>,
    /// `true`: the buyer says they are at least `min_age` of the quote.
    confirm_age: Option<bool>,
    /// Language of the buyer, such as `vi`: product names in the order, and mails.
    #[validate(length(max = 35))]
    locale: Option<String>,
}

/// Something in the cart, with the price of this moment.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CartLineResponse {
    variant_id: Uuid,
    product_id: Option<Uuid>,
    quantity: i64,
    sku: Option<String>,
    #[schema(example = "Steel flask")]
    name: Option<String>,
    /// The options, such as `Red / M`.
    label: Option<String>,
    image_file_id: Option<Uuid>,
    /// Price of one, for this buyer.
    unit_price_minor: Option<i64>,
    price_includes_tax: Option<bool>,
    /// Tax included, before discounts; `null` when it cannot be bought now.
    amount_minor: Option<i64>,
    total_minor: Option<i64>,
    /// Why it cannot be bought now: `gone`, `not_on_sale`, `no_price`, `prohibited`, `too_many`, `not_supported` or `out_of_stock`. `null`: it
    /// can.
    problem: Option<String>,
    /// The buyer has to be at least this old.
    min_age: Option<i32>,
    /// Sentences the law wants the buyer to see.
    statements: Vec<String>,
}

/// Dòng cùng tiền của nó. `totals.lines` chỉ có các dòng mua được, theo đúng thứ tự.
fn cart_lines(lines: &[PricedLine], totals: Option<&Totals>) -> Vec<CartLineResponse> {
    let mut sums = totals.map(|totals| totals.lines.iter()).into_iter().flatten();
    let rows = lines.iter().map(|line| {
        let own = if line.obstacle.is_none() { sums.next() } else { None };
        let sum = |pick: fn(&crate::totals::PartTotal) -> i64| {
            own.map(|parts| parts.iter().map(pick).sum::<i64>())
        };
        let info = line.info.as_ref();
        CartLineResponse {
            variant_id: line.variant_id,
            quantity: line.quantity,
            product_id: info.map(|info| info.product_id),
            sku: info.map(|info| info.sku.clone()),
            name: info.map(|info| info.name.clone()),
            label: info.map(|info| info.label.clone()),
            image_file_id: info.and_then(|info| info.image_file_id),
            unit_price_minor: line
                .price
                .as_ref()
                .filter(|_| info.is_some())
                .map(|one| one.amount_minor),
            price_includes_tax: line
                .price
                .as_ref()
                .filter(|_| info.is_some())
                .map(|one| one.tax_included),
            amount_minor: sum(|part| part.amount_minor),
            total_minor: sum(|part| part.total_minor),
            problem: line.obstacle.map(|obstacle| obstacle.as_str().to_owned()),
            min_age: line.conditions.as_ref().and_then(|rules| rules.min_age),
            statements: line
                .conditions
                .as_ref()
                .map(|rules| rules.statements.clone())
                .unwrap_or_default(),
        }
    });
    rows.collect()
}

/// A cart.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CartResponse {
    /// Only when this request made a new cart: keep it, it opens the cart and is never shown again.
    cart_key: Option<String>,
    #[schema(example = "VND")]
    currency: String,
    lines: Vec<CartLineResponse>,
    /// Total of the lines that can be bought, tax included, without delivery and discounts.
    goods_minor: i64,
    tax_minor: i64,
}

impl CartResponse {
    fn new(view: &CartView, cart_key: Option<String>) -> Self {
        let totals = view.totals.as_ref();
        CartResponse {
            cart_key,
            currency: view.currency.code().to_owned(),
            lines: cart_lines(&view.lines, totals),
            goods_minor: totals.map_or(0, |totals| totals.total_minor),
            tax_minor: totals.map_or(0, |totals| totals.tax_minor),
        }
    }
}

/// A way to deliver.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct ShippingOptionResponse {
    /// Send it as `shipping_method`.
    code: String,
    #[schema(example = "Standard delivery")]
    name: String,
    /// Tax included.
    fee_minor: i64,
    /// `true`: the buyer fetches the goods; no address is needed.
    pickup: bool,
    /// Within how many days the buyer gets the goods, fewest and most; `null`: not said.
    min_days: Option<i32>,
    max_days: Option<i32>,
}

/// What the order would be.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct QuoteResponse {
    #[schema(example = "VND")]
    currency: String,
    lines: Vec<CartLineResponse>,
    discounts: Vec<QuoteDiscountResponse>,
    /// The points of the signed-in buyer; `null`: they take part in no loyalty programme here, or the shop offers none now.
    #[schema(inline)]
    points: Option<QuotePointsResponse>,
    /// Codes of the request that give nothing. An order with one of them is refused: take them out.
    refused_codes: Vec<RefusedCodeResponse>,
    /// Ways to deliver to the address; empty when nothing has to be delivered, or when the shop does not deliver there.
    shipping_methods: Vec<ShippingOptionResponse>,
    /// The chosen one; its fee is in the total. `null`: not chosen yet, so the total has no delivery fee.
    shipping_method: Option<String>,
    payment_methods: Vec<String>,
    /// How to pay by bank transfer, when the shop takes it.
    bank_instructions: Option<String>,
    goods_minor: i64,
    discount_minor: i64,
    /// Delivery fee after its discounts.
    shipping_minor: i64,
    net_minor: i64,
    /// An estimate with the rates of today: it becomes final on the day of the delivery. `total_minor` does not change.
    tax_minor: i64,
    tax_rates: Vec<OrderTaxRateResponse>,
    /// What the buyer pays. Send it as `expected_total_minor`.
    total_minor: i64,
    /// The buyer has to confirm to be at least this old (`confirm_age`). Goods the law or the shop bars from cash (alcohol) take cash out of the `payment_methods`.
    min_age: Option<i32>,
    /// `true`: the buyer gives their own address (`address`) even when they fetch the goods: the law asks for it, as for alcohol bought
    /// online.
    address_required: bool,
    /// Terms to show before the buyer orders. Within how many hours the shop accepts an order that is paid on delivery; after that it cancels itself.
    answer_hours: i32,
    /// Within how many hours an order has to be paid when it is not paid on delivery; after that it cancels itself.
    payment_hours: i32,
    /// Within how many days after the delivery goods can be returned because the buyer changed their mind; 0: not. The order keeps this promise.
    /// Goods that are not as promised can always be returned.
    return_days: i32,
}

/// A discount of the quote.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct QuoteDiscountResponse {
    code: Option<String>,
    label: String,
    amount_minor: i64,
    /// `true`: it lowers the delivery fee and is already off `shipping_minor`. `false`: it is part of `discount_minor`.
    on_shipping: bool,
    /// How it was worked out, in the language asked for when there is one.
    explanation: Option<String>,
}

/// Points of the loyalty programme on these goods.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct QuotePointsResponse {
    /// Points the buyer has; below 0 when they owe some.
    balance: i64,
    /// Most points these goods take, and what they would take off.
    usable: i64,
    usable_minor: i64,
    /// Points used in this quote, and what they take off: it is one of the `discounts`. Send `used` as `points` of the order.
    used: i64,
    used_minor: i64,
    /// Fewest points of one order.
    min_points: i64,
    /// Why none is used although there are points: `no_points`, `below_minimum`, `not_for_these_goods` (the law or other discounts leave no room) or `turned_off`.
    problem: Option<String>,
}

impl From<PointsOffer> for QuotePointsResponse {
    fn from(offer: PointsOffer) -> Self {
        QuotePointsResponse {
            balance: offer.balance,
            usable: offer.usable,
            usable_minor: offer.usable_minor,
            used: offer.used,
            used_minor: offer.used_minor,
            min_points: offer.min_points,
            problem: offer.problem.map(str::to_owned),
        }
    }
}

/// A code that gives nothing here.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct RefusedCodeResponse {
    code: String,
    /// Why, as a code of the module that gives discounts, such as `not_usable`.
    #[schema(example = "not_usable")]
    reason: String,
}

impl QuoteResponse {
    fn new(quote: Purchase) -> Result<Self, Error> {
        let totals = quote.totals.as_ref();
        let parts = totals.map(|totals| totals.lines.iter().flatten().chain(&totals.shipping));
        let rows = parts.into_iter().flatten();
        let rows = rows.map(|part| (part.tax_rate.clone(), part.net_minor, part.tax_minor));
        let transfer = quote.shop.bank_transfer;
        Ok(QuoteResponse {
            currency: quote.currency.code().to_owned(),
            lines: cart_lines(&quote.lines, totals),
            tax_rates: by_rate(quote.currency, rows)?,
            goods_minor: totals.map_or(0, |totals| totals.goods_minor),
            discount_minor: totals.map_or(0, |totals| totals.discount_minor),
            shipping_minor: totals.map_or(0, |totals| totals.shipping_minor),
            net_minor: totals.map_or(0, |totals| totals.net_minor),
            tax_minor: totals.map_or(0, |totals| totals.tax_minor),
            total_minor: totals.map_or(0, |totals| totals.total_minor),
            shipping_method: quote.shipping.map(|rate| rate.code),
            shipping_methods: quote
                .rates
                .into_iter()
                .map(|rate| ShippingOptionResponse {
                    code: rate.code,
                    name: rate.name,
                    fee_minor: rate.fee_minor,
                    pickup: rate.pickup,
                    min_days: rate.days.map(|(fewest, _)| fewest),
                    max_days: rate.days.map(|(_, most)| most),
                })
                .collect(),
            discounts: quote
                .discounts
                .into_iter()
                .map(|one| QuoteDiscountResponse {
                    code: one.code,
                    label: one.label,
                    amount_minor: one.amount_minor,
                    on_shipping: one.on_shipping,
                    explanation: one.explanation,
                })
                .collect(),
            points: quote.points.map(QuotePointsResponse::from),
            refused_codes: quote
                .refused_codes
                .into_iter()
                .map(|one| RefusedCodeResponse { code: one.code, reason: one.reason })
                .collect(),
            payment_methods: quote.payment_methods,
            bank_instructions: quote.shop.bank_instructions.filter(|_| transfer),
            min_age: quote.min_age,
            address_required: quote.asks_address,
            answer_hours: quote.shop.answer_hours,
            payment_hours: quote.shop.payment_hours,
            return_days: quote.shop.return_days,
        })
    }
}

/// The order that was placed.
#[derive(Debug, Serialize, Deserialize, Schema)]
pub(crate) struct CheckedOutResponse {
    order: MyOrderResponse,
    /// For a buyer without an account: together with the number it opens the order (`POST /orders/guest/view`). Keep it for the buyer; it is also
    /// in the mail. `null` for a signed-in buyer, whose orders are under `/orders/me`.
    access_key: Option<String>,
}

impl Shopfront {
    async fn here(
        &self,
        tenant: &TenantContext,
        site: &SiteQuery,
        domain: &RequestDomain,
    ) -> Result<Place, Error> {
        self.service.place(tenant, site.site.as_deref(), domain).await
    }
}

/// See the cart.
///
/// The cart of the signed-in person, or the one of `cart_key`. Prices, names and what can be bought are those of this moment. A key nobody knows
/// gives an empty cart.
#[endpoint(
    post,
    path = "/cart/view",
    public,
    params(SiteQuery),
    request_body = ViewCartRequest,
    responses(
        (status = 200, description = "The cart.", body = Data<CartResponse>),
        (status = 404, description = "There is no such website; code `orders.site_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn view_cart(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    domain: RequestDomain,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<ViewCartRequest>,
) -> Result<NoStore<Data<CartResponse>>, Error> {
    let place = state.here(&tenant, &site, &domain).await?;
    let owner = owner(principal.as_ref(), input.cart_key.as_deref());
    let locale = input.locale.as_deref();
    let view = state.service.view_cart(&tenant, &place, owner.as_ref(), locale).await?;
    Ok(NoStore(Data { data: CartResponse::new(&view, None) }))
}

/// Put a product variant into the cart, change its quantity or take it out.
///
/// Safe to send again unless `add` is set. The answer has a `cart_key` when a new cart was made for somebody who is not signed in.
#[endpoint(
    post,
    path = "/cart/lines",
    public,
    params(SiteQuery),
    request_body = SetCartLineRequest,
    responses(
        (status = 200, description = "The cart after the change.", body = Data<CartResponse>),
        (status = 404, description = "There is no such website (`orders.site_not_found`), or it does not sell this variant (`orders.variant_not_found`).", body = Problem),
        (status = 409, description = "The cart has too many different products; code `orders.cart_full`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many new carts from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn set_cart_line(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    domain: RequestDomain,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<SetCartLineRequest>,
) -> Result<NoStore<Data<CartResponse>>, Error> {
    let place = state.here(&tenant, &site, &domain).await?;
    let key = input.cart_key.as_deref();
    let mine = owner(principal.as_ref(), key);
    let service = &state.service;
    // Khoá không ai biết cũng sẽ thành giỏ mới, nên đếm như không có khoá.
    if service.needs_new_cart(&tenant, &place, mine.as_ref()).await? {
        state.limits.check(&tenant, Limited::NewCart, principal.as_ref(), &client).await?;
    }
    let (variant, quantity, add) = (input.variant_id, input.quantity, input.add.unwrap_or(false));
    let new_key =
        service.change_cart(&tenant, &place, mine.as_ref(), variant, quantity, add).await?;
    let mine = owner(principal.as_ref(), new_key.as_deref().or(key));
    let locale = input.locale.as_deref();
    let view = service.view_cart(&tenant, &place, mine.as_ref(), locale).await?;
    Ok(NoStore(Data { data: CartResponse::new(&view, new_key) }))
}

/// Move the cart from before signing in into your own.
///
/// Quantities of the same variant are added up, and the old cart is gone; sending it again changes nothing.
#[endpoint(
    post,
    path = "/cart/merge",
    signed_in,
    params(SiteQuery),
    request_body = MergeCartRequest,
    responses(
        (status = 200, description = "Your cart.", body = Data<CartResponse>),
        (status = 403, description = "Not a sign-in session of the person themselves; code `orders.own_session_required`.", body = Problem),
        (status = 404, description = "There is no such website; code `orders.site_not_found`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn merge_cart(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Principal,
    domain: RequestDomain,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<MergeCartRequest>,
) -> Result<NoStore<Data<CartResponse>>, Error> {
    let user = account(&principal)?;
    let place = state.here(&tenant, &site, &domain).await?;
    state.service.merge_cart(&tenant, &place, user, &input.cart_key).await?;
    let mine = owner(Some(&principal), None);
    let locale = input.locale.as_deref();
    let view = state.service.view_cart(&tenant, &place, mine.as_ref(), locale).await?;
    Ok(NoStore(Data { data: CartResponse::new(&view, None) }))
}

/// See what ordering the cart would cost.
///
/// Changes nothing and holds no goods. Call it again after each choice; `total_minor` of the last answer goes into the order.
#[endpoint(
    post,
    path = "/checkout/quote",
    public,
    params(SiteQuery),
    request_body = QuoteCheckoutRequest,
    responses(
        (status = 200, description = "The order as it would be.", body = Data<QuoteResponse>),
        (status = 404, description = "There is no such website; code `orders.site_not_found`.", body = Problem),
        (status = 409, description = "The amounts are too large; code `orders.amount_too_large`.", body = Problem),
        (status = 422, description = "A value is invalid; see `errors`.", body = Problem),
    )
)]
async fn quote_checkout(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    domain: RequestDomain,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<QuoteCheckoutRequest>,
) -> Result<NoStore<Data<QuoteResponse>>, Error> {
    let place = state.here(&tenant, &site, &domain).await?;
    let mine = owner(principal.as_ref(), input.cart_key.as_deref());
    let choices = Choices {
        locale: input.locale,
        destination: input.address.map(Into::into),
        shipping: input.shipping_method,
        payment_method: input.payment_method,
        codes: input.discount_codes.unwrap_or_default(),
        points: input.points,
        ..Choices::default()
    };
    let typist = typist(principal.as_ref(), &client);
    let cart = mine.as_ref().map(Owner::name);
    let guesser = typist.guesser(cart.as_deref());
    let quote = state.service.quote(&tenant, &place, mine.as_ref(), &choices, guesser).await?;
    Ok(NoStore(Data { data: QuoteResponse::new(quote)? }))
}

/// Order everything in the cart.
///
/// The goods are held for the order at once. The shop still has to accept it: until its status is `confirmed` there is no contract yet. Sent again
/// with the same `checkout_key`: the same order, never a second one; so repeat it after a lost answer.
#[endpoint(
    post,
    path = "/checkout",
    public,
    params(SiteQuery),
    request_body = CheckOutRequest,
    responses(
        (status = 200, description = "The order. For a repeated request: as it is now.", body = Data<CheckedOutResponse>),
        (status = 403, description = "The shop does not take this order; code `orders.not_accepted`.", body = Problem),
        (status = 404, description = "There is no such website; code `orders.site_not_found`.", body = Problem),
        (status = 409, description = "Nothing was ordered: the cart is empty (`orders.cart_empty`) or changed meanwhile (`orders.cart_changed`), a line cannot be bought (`orders.lines_not_sellable`), there is not enough stock (`orders.not_enough_stock`), the total is another one (`orders.total_changed`), the shop does not deliver there (`orders.no_shipping_method`), the age is not confirmed (`orders.age_not_confirmed`), there are no discount codes (`orders.no_discount_codes`), a code gives nothing (a code of the module that gives discounts, such as `promotions.code_not_usable`), the order is too large (`orders.too_many_goods`, `orders.amount_too_large`), the points cannot be used (`orders.no_points`, `customers.points_not_usable`, `customers.points_changed`), the key placed another order (`orders.checkout_key_reused`), or it was interrupted (`orders.checkout_interrupted`: send it again).", body = Problem),
        (status = 422, description = "A value is missing or invalid; see `errors`.", body = Problem),
        (status = 429, description = "Too many orders from this address; code `orders.too_many_requests`.", body = Problem),
    )
)]
async fn check_out(
    State(state): State<Arc<Shopfront>>,
    tenant: TenantContext,
    principal: Option<Principal>,
    client: ClientInfo,
    domain: RequestDomain,
    Query(site): Query<SiteQuery>,
    ValidJson(input): ValidJson<CheckOutRequest>,
) -> Result<NoStore<Data<CheckedOutResponse>>, Error> {
    state.limits.check(&tenant, Limited::Checkout, principal.as_ref(), &client).await?;
    let place = state.here(&tenant, &site, &domain).await?;
    let mine = owner(principal.as_ref(), input.cart_key.as_deref());
    let checkout = Checkout {
        asked: asked(&(place.org_id, &input))?,
        key: input.checkout_key,
        expected_total_minor: input.expected_total_minor,
        choices: Choices {
            name: input.name,
            email: input.email,
            phone: input.phone,
            locale: input.locale,
            destination: input.address.map(Into::into),
            shipping: input.shipping_method,
            payment_method: Some(input.payment_method),
            codes: input.discount_codes.unwrap_or_default(),
            points: input.points,
            note: input.note,
            confirm_age: input.confirm_age.unwrap_or(false),
        },
    };
    let service = &state.service;
    let typist = typist(principal.as_ref(), &client);
    let cart = mine.as_ref().map(Owner::name);
    let guesser = typist.guesser(cart.as_deref());
    let placed = service
        .checkout(&tenant, principal.as_ref(), &place, mine.as_ref(), &checkout, guesser)
        .await?;
    let steps = service.steps(&tenant, placed.order.id).await?;
    let view = service.view(&tenant, placed.order).await?;
    let order = my_view(view, steps)?;
    Ok(NoStore(Data { data: CheckedOutResponse { order, access_key: placed.secret } }))
}
