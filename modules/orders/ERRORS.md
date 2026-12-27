# Error codes of `orders`

The `type` of every `orders.…` problem links to the row of its `code` here (`Manifest::error_docs` in `src/lib.rs`). Branch on
`code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a message:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `name`, `address.recipient_name`, `address.line`, `note`, `staff_note`, `label` and other text | `length`, `characters` | Empty, only spaces, too long; control or invisible characters. |
| `email`, `phone`, `address.recipient_phone` | `email`, `phone` | Not an email address; not a phone number that can be written in international format. |
| `name`, `phone`, `address`, `shipping_method`, `payment_method` | `required` | An order needs a name, an email address or a phone number, a phone number and an address when something is delivered, and the two choices. |
| `address.saved_id` | `not_found` | Not an address of this customer. |
| `address.province_code`, `address.commune_code` | `address.…` | Refused by the module `address`: unknown, no longer in force, or a commune of another province. |
| `shipping_method`, `payment_method` | `not_offered` | Not offered (any more): ask for a new quote. |
| `quantity`, `amount_minor`, `fee_minor` and other numbers | `range` | Outside the documented range. |
| `key`, `checkout_key` | `format` | Not 1 to 100 letters, digits, `-`, `_`, `.` and `:`. |
| `status`, `reason`, `method`, `tax_method` | `choice` | Not one of the documented values. |
| `lines` | `length`, `duplicate`, `repeated`, `empty`, `not_found` | No or too many lines; the same thing twice; a line that is not of this order or return; nothing came back. |
| `lines.<n>.quantity` | `range` | More is returned than was delivered and not returned yet. |
| `discount` | `invalid`, `required` | Neither `amount_minor` nor `percent`, or a wrong one. |
| `discount_codes` | `length` | Too many codes, or one that is too long. |
| `note` | `required` | A reversal needs its reason. |
| `reference` | `required` | A bank transfer needs the number of its transaction. |
| `delivered_at` | `future`, `before_shipping` | Later than now; before the goods were handed to the carrier. |
| `until` | `range` | Not in the next 90 days. |
| `customer_id` | `not_found` | No such customer. |

`orders.lines_not_sellable` and `orders.not_enough_stock` are a `409` that also has `errors`; there `field` is the id of the variant and `code` one of
`gone`, `not_on_sale`, `no_price`, `prohibited`, `too_many`, `not_supported`, `out_of_stock`.

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="orders.order_not_found"></a>`orders.order_not_found` | 404 | No order with this id where you may look; for a buyer: no order of theirs, or the number and the key do not belong together. | Check the id. A buyer without an account needs the number and the key of the mail. |
| <a id="orders.payment_not_found"></a>`orders.payment_not_found` | 404 | This order has no such payment that arrived. | Read the order again. |
| <a id="orders.return_not_found"></a>`orders.return_not_found` | 404 | No return with this id where you may look. | List the returns again. |
| <a id="orders.shipping_method_not_found"></a>`orders.shipping_method_not_found` | 404 | No way to deliver with this id where you may look. | List them again. |
| <a id="orders.site_not_found"></a>`orders.site_not_found` | 404 | The tenant setting `content.sites` has no such website. | Check the `site` parameter. |
| <a id="orders.variant_not_found"></a>`orders.variant_not_found` | 404 | This website does not sell the variant. | Load the product again. |
| <a id="orders.own_session_required"></a>`orders.own_session_required` | 403 | `/me…` is for the person themselves, signed in: not an API key, app, AI agent or support staff. | Sign the person in. Staff use the endpoints with an id. |
| <a id="orders.not_accepted"></a>`orders.not_accepted` | 403 | The shop does not sell to this customer. | Tell the buyer to contact the shop. |
| <a id="orders.too_many_requests"></a>`orders.too_many_requests` | 429 | Too many orders, new carts or looked-up orders from one network address. | Wait `Retry-After` seconds. |
| <a id="orders.cart_empty"></a>`orders.cart_empty` | 409 | There is nothing in the cart; perhaps it was just ordered. | Show the cart again. |
| <a id="orders.cart_changed"></a>`orders.cart_changed` | 409 | Something of this order is no longer in the cart: the buyer took it out, or another order just bought it. Nothing was ordered. | Show the cart again. |
| <a id="orders.cart_full"></a>`orders.cart_full` | 409 | The cart has the most different products it can have. | Order first, or take something out. |
| <a id="orders.lines_not_sellable"></a>`orders.lines_not_sellable` | 409 | Some lines cannot be ordered now; `errors` says which and why. | Show the cart again and let the buyer change it. |
| <a id="orders.not_enough_stock"></a>`orders.not_enough_stock` | 409 | There is not enough stock; `errors` names the variants. | Lower the quantity. |
| <a id="orders.total_changed"></a>`orders.total_changed` | 409 | The total is no longer the one the buyer saw; the message has the new one. Nothing was ordered. | Show a new quote, then order with its total. |
| <a id="orders.age_not_confirmed"></a>`orders.age_not_confirmed` | 409 | Something may only be sold from an age on. | Ask the buyer, then send `confirm_age: true`. |
| <a id="orders.no_shipping_method"></a>`orders.no_shipping_method` | 409 | The shop has no way to deliver to this address. | The shop adds one under `/orders/shipping-methods`. |
| <a id="orders.no_points"></a>`orders.no_points` | 409 | Points were sent, but the buyer has no profile here. | Send the order without `points`, or let them sign in. |
| <a id="orders.points_need_person"></a>`orders.points_need_person` | 403 | An AI agent wants to pay with the points of a customer. | A person enters the order, or the buyer orders it. |
| <a id="orders.no_discount_codes"></a>`orders.no_discount_codes` | 409 | Codes were sent, but no module gives discounts here. | Send the order without codes. |
| <a id="orders.too_many_goods"></a>`orders.too_many_goods` | 409 | More different goods than one order can hold, those inside bundles counted. | Split it into several orders. |
| <a id="orders.amount_too_large"></a>`orders.amount_too_large` | 409 | The amounts are beyond what can be written exactly. | Split it into several orders. |
| <a id="orders.checkout_key_reused"></a>`orders.checkout_key_reused` | 409 | The key already placed an order with other content. | A new order needs a new key. |
| <a id="orders.checkout_interrupted"></a>`orders.checkout_interrupted` | 409 | The order was given up before it was finished. Nothing was ordered. | Send it again. |
| <a id="orders.wrong_status"></a>`orders.wrong_status` | 409 | The order is not in a status where this can be done; the message says which one it has. | Read the order again. |
| <a id="orders.already_delivered"></a>`orders.already_delivered` | 409 | The order is already recorded as delivered, at another moment. Its tax is final. | Leave it, or do not send `delivered_at`. |
| <a id="orders.being_shipped"></a>`orders.being_shipped` | 409 | Its goods are leaving the warehouse at this moment. | Read the order again in a moment. |
| <a id="orders.goods_not_held"></a>`orders.goods_not_held` | 409 | The goods are no longer held and there are not enough. | Hold them again (`/hold-goods`) when they arrive, or cancel the order. |
| <a id="orders.not_paid"></a>`orders.not_paid` | 409 | The buyer still owes money. | Record the payment first. |
| <a id="orders.refund_due"></a>`orders.refund_due` | 409 | The shop still owes the buyer money of this order, or a refund is still `pending`. | Give it back (`/refunds`) first, or wait for the gateway. |
| <a id="orders.return_open"></a>`orders.return_open` | 409 | A return still waits. | Answer it, or receive its goods. |
| <a id="orders.nothing_to_deliver"></a>`orders.nothing_to_deliver` | 409 | The order is fetched at the shop, or has nothing to deliver. | There is no address to correct. To hand over an order the buyer fetches, send no carrier and no tracking code; to deliver it, cancel it and place one with delivery. |
| <a id="orders.other_province"></a>`orders.other_province` | 409 | The delivery fee was worked out for another province. | Cancel the order and place a new one. |
| <a id="orders.cash_not_allowed"></a>`orders.cash_not_allowed` | 409 | The order has goods that may not be paid in cash (alcohol sold online, or a `no_cash` rule of the shop). | Record a bank transfer, or let the buyer pay through the gateway. |
| <a id="orders.more_than_due"></a>`orders.more_than_due` | 409 | More money than the buyer agreed to pay, what was already paid counted, and more than the order still owes; the message says how much can still be recorded. | Record that much; give the rest back to the buyer. |
| <a id="orders.more_than_refundable"></a>`orders.more_than_refundable` | 409 | More than the shop owes the buyer now, or more than that payment had left; the message says the most. | Cancel the order or receive the returned goods first. |
| <a id="orders.payment_not_reversible"></a>`orders.payment_not_reversible` | 409 | Only an entry staff made by hand can be reversed, and not one a payment gateway confirmed. | What a gateway reported is corrected at the payment partner. |
| <a id="orders.payment_given_back"></a>`orders.payment_given_back` | 409 | The money of this payment was given back, at least in part. | Reverse that refund first, if it was a mistake too. |
| <a id="orders.payment_conflict"></a>`orders.payment_conflict` | 409 | The key or the transaction number already recorded something else: another amount, way to pay or number; or the refund already has another outcome. | Look at the payments of the order before you use a new key. |
| <a id="orders.gateway_not_offered"></a>`orders.gateway_not_offered` | 409 | No payment gateway of this name, or not for this shop or order. | Offer the `payment_methods` of the quote. |
| <a id="orders.return_too_late"></a>`orders.return_too_late` | 409 | The time to return for this reason is over, or the shop does not take goods back for it. | `return_windows` of the order says what is possible. |
| <a id="orders.return_key_reused"></a>`orders.return_key_reused` | 409 | The key already asked for another return. | A new return needs a new key. |
| <a id="orders.return_closed"></a>`orders.return_closed` | 409 | The return is `rejected`, `withdrawn` or `received`. | Ask for a new return. |
| <a id="orders.too_many_returns"></a>`orders.too_many_returns` | 409 | The order has the most returns it can have. | Staff receives several goods in one return. |
| <a id="orders.too_many_shipping_methods"></a>`orders.too_many_shipping_methods` | 409 | The unit has the most ways to deliver it can have. | Delete one first. |
| <a id="orders.export_too_large"></a>`orders.export_too_large` | 409 | More orders than one file holds. | Export them in parts with `from` and `to`. |
