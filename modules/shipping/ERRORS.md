# Error codes of `shipping`

The `type` of every `shipping.…` problem links to the row of its `code` here (`Manifest::error_docs` in `src/lib.rs`). Branch on
`code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a message:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `name`, `description`, `note`, `line`, `tracking_code`, `carrier_name` and other text | `length`, `characters` | Empty, only spaces, too long; control or invisible characters. |
| `kind`, `inspection`, `status`, `state`, `reason` | `choice` | Not one of the documented values. |
| `kind` | `fixed` | The kind of a way to deliver cannot change. |
| `carrier` | `unknown` | Not the name of a connected carrier. |
| `carrier`, `carrier_service`, `live_fee` | `only_carrier` | Only for a way to deliver of kind `carrier`. |
| `*_minor`, `*_grams`, `*_mm`, `position`, `quantity`, `starts_at` | `range` | Outside the documented range. |
| `areas` | `length`, `unknown` | No or too many places; a province or commune that is not in force. |
| `rates`, `goods` | `length`, `pickup` | No or too many lines; a zone in the fees of a way to deliver where buyers fetch the goods. |
| `rates.<n>.zone_id` | `not_found`, `duplicate` | Not a zone of the unit or a unit above it; the same line twice. |
| `rates.<n>.max_days` | `required`, `days` | Buyers have to know when they get the goods; without `min_days`, or less than it. |
| `rates.<n>.step_grams` | `required` | `step_fee_minor` needs it. |
| `sender.phone`, `sender.province_code`, `sender.commune_code` | `phone`, `address.…` | Not a phone number; refused by the module `address`. |
| `service_id` | `no_address` | The order has no address: only a way to deliver where the buyer fetches the goods fits. |
| `at` | `required`, `future`, `before_order`, `before_shipping` | Imported files: missing for a failed delivery. Later than now; before the order was placed; before the goods left. |
| `active` | `required` | At the unit of the way to deliver itself it is on or off. |
| `carrier_name`, `tracking_code` | `connected`, `pickup` | The parcel goes with a connected carrier: its name is fixed. The buyer fetches the goods: nobody brings them. |
| `carrier_cash_minor`, `carrier_has_address` | `not_booked`, `range` | Only a parcel booked with a connected carrier has it. |
| `reason` | `required`, `only_failed` | A failed delivery needs its reason; nothing else has one. |
| `restock` | `required`, `lost`, `only_returned` | Say whether goods that came back can be sold again; lost goods cannot. |
| `collected_minor` | `only_delivered` | Cash is told with a delivery. |
| `from` | `range` | After `to`, or more than 366 days before it. |
| `parcel` (imported files) | `not_found`, `ambiguous` | No parcel you may change has this code; several have it: send its id. |

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="shipping.service_not_found"></a>`shipping.service_not_found` | 404 | No way to deliver with this id where you may look, or none at that unit. | List them again. |
| <a id="shipping.zone_not_found"></a>`shipping.zone_not_found` | 404 | No delivery zone with this id where you may look. | List them again. |
| <a id="shipping.tariff_not_found"></a>`shipping.tariff_not_found` | 404 | This way to deliver has no such fee table. | List its fee tables again. |
| <a id="shipping.parcel_not_found"></a>`shipping.parcel_not_found` | 404 | No parcel with this id where you may look. | List the parcels again. |
| <a id="shipping.cash_not_found"></a>`shipping.cash_not_found` | 404 | No cash collection with this id where you may look. | List the collections again. |
| <a id="shipping.order_not_found"></a>`shipping.order_not_found` | 404 | No such order where you may look; for a buyer: no order of theirs, or the number and the key do not belong together. | Check the id. A buyer without an account needs the number and the key of the mail. |
| <a id="shipping.unit_not_found"></a>`shipping.unit_not_found` | 404 | No unit with this id. | Read the organization tree again. |
| <a id="shipping.site_not_found"></a>`shipping.site_not_found` | 404 | The tenant setting `content.sites` has no such website. | Check the `site` parameter. |
| <a id="shipping.message_too_long"></a>`shipping.message_too_long` | 400 | Carriers only: one message tells more updates than are taken at once. | Send it in parts. |
| <a id="shipping.own_session_required"></a>`shipping.own_session_required` | 403 | `/me…` is for the person themselves, signed in: not an API key, app, AI agent or support staff. | Sign the person in. Staff use the endpoints with an id. |
| <a id="shipping.too_many_requests"></a>`shipping.too_many_requests` | 429 | Too many orders were looked up from one network address. | Wait `Retry-After` seconds. |
| <a id="shipping.order_not_ready"></a>`shipping.order_not_ready` | 409 | The order was not accepted yet, or is delivered or cancelled. | Accept the order first (`/orders/{id}/confirm`). |
| <a id="shipping.order_not_paid"></a>`shipping.order_not_paid` | 409 | The buyer pays this order before it is sent and has not paid all of it. | Wait for the money, or record it in the order. |
| <a id="shipping.nothing_to_send"></a>`shipping.nothing_to_send` | 409 | The order has only services or digital goods. | Record its steps in the order. |
| <a id="shipping.service_gone"></a>`shipping.service_gone` | 409 | The way to deliver the buyer chose was deleted, or stayed with the tenant the shop was split off from. | Send the order again with a `service_id` of `GET /shipping/services`. |
| <a id="shipping.parcel_exists"></a>`shipping.parcel_exists` | 409 | The order already has another parcel; the message has its number. | Cancel that one first. |
| <a id="shipping.parcel_busy"></a>`shipping.parcel_busy` | 409 | Another step of this parcel is being recorded in its order. | Read the parcel again in a moment. A step that was interrupted is finished by itself within a few minutes. |
| <a id="shipping.parcel_booked"></a>`shipping.parcel_booked` | 409 | The carrier has the parcel as it is, or was asked to book it and has not said yet; only its note and `carrier_cash_minor` can change. | Cancel it and make a new one. |
| <a id="shipping.wrong_status"></a>`shipping.wrong_status` | 409 | Not possible from where the parcel is; the message says where that is. | Read the parcel again. |
| <a id="shipping.order_cancelled"></a>`shipping.order_cancelled` | 409 | The order of the parcel was cancelled, so it cannot be delivered. Also the `problem` of a parcel that is still on its way for a cancelled order. | Bring the goods back and record `returned`, or cancel the parcel at the carrier. It was delivered and the buyer keeps the goods: settle it with them, correct the stock, then `POST …/close`. |
| <a id="shipping.tracking_code_taken"></a>`shipping.tracking_code_taken` | 409 | Another parcel booked with this carrier has the code. Also the `problem` of a parcel somebody typed a code for that the carrier then gave to another parcel. | Correct or remove the typed code. |
| <a id="shipping.no_label"></a>`shipping.no_label` | 409 | No connected carrier booked this parcel. | Print a label of your own. |
| <a id="shipping.address_missing"></a>`shipping.address_missing` | 409 | The order has no address any more (its personal data was erased). | Cancel the parcel. |
| <a id="shipping.sender_missing"></a>`shipping.sender_missing` | 409 | Neither the unit nor one above it says where it sends from. | `PUT /shipping/senders/{org_id}`, then book again. |
| <a id="shipping.booked_elsewhere"></a>`shipping.booked_elsewhere` | 409 | Booked with the carrier account the shop had before it was split off or merged. | Settle it on the page of the carrier; then record the result here, or cancel with `cancelled_at_carrier: true`. |
| <a id="shipping.booked_by_hand"></a>`shipping.booked_by_hand` | 409 | Somebody typed the tracking code of a booking they made on the page of the carrier, so nothing is cancelled there from here. | Cancel it on that page, then send `cancelled_at_carrier: true`. |
| <a id="shipping.carrier_not_available"></a>`shipping.carrier_not_available` | 409 | The connector of this carrier is not installed any more, or not in the plan of the shop. | Install it or change the plan; or choose another `service_id`; or cancel with `cancelled_at_carrier: true`. |
| <a id="shipping.carrier_unavailable"></a>`shipping.carrier_unavailable` | 503 | The carrier did not answer. | Try again. Bookings and cancellations are asked again by themselves. |
| <a id="shipping.cash_not_allowed"></a>`shipping.cash_not_allowed` | 409 | The order has goods that may not be paid in cash (alcohol sold online). | Take a bank transfer and record it in the order. |
| <a id="shipping.cash_needs_person"></a>`shipping.cash_needs_person` | 403 | An AI agent sent `collected_minor` with a delivery, or in an imported file. | Record the delivery without it, then `POST /shipping/collections/{id}/record`, which a person approves. |
| <a id="shipping.cash_already_recorded"></a>`shipping.cash_already_recorded` | 409 | Another amount is already recorded. | Reverse the payment in the order and record the right one there. |
| <a id="shipping.tariff_exists"></a>`shipping.tariff_exists` | 409 | Another fee table starts at the same moment. | Choose another moment, or delete the other one. |
| <a id="shipping.tariff_started"></a>`shipping.tariff_started` | 409 | The table already applies: it stays as a record. | Add the next one. |
| <a id="shipping.zone_in_use"></a>`shipping.zone_in_use` | 409 | A fee table, perhaps an old one, names the zone. | Keep it, or delete the ways to deliver that use it. |
| <a id="shipping.too_many_services"></a>`shipping.too_many_services` | 409 | The unit has the most ways to deliver it can have. | Delete some. |
| <a id="shipping.too_many_zones"></a>`shipping.too_many_zones` | 409 | The unit has the most zones it can have. | Delete some, or put more places in one. |
| <a id="shipping.too_many_tariffs"></a>`shipping.too_many_tariffs` | 409 | The way to deliver has the most fee tables it can have. | Add another way to deliver. |

A carrier that refuses answers with a code of its own connector (`409`). `orders.…` codes: the order cannot follow the parcel;
[`modules/orders/ERRORS.md`](../orders/ERRORS.md) explains them.

## What `problem` says

Parcels, collections and updates carry a `problem` when somebody has to look at them. It is one of the codes above, a code of `orders` or of the
connector, or one of these:

| `problem` | On | Meaning | What to do |
| --------- | -- | ------- | ---------- |
| `shipping.cash_changed` | parcel | The carrier collects `carrier_cash_minor`, the buyer still owes `cash_minor`. | Cancel the parcel and make a new one, or change it at the carrier and send the new amount as `carrier_cash_minor`. |
| `shipping.address_changed` | parcel | The address of the order was corrected after the carrier got it. | Cancel the parcel and make a new one, or change it at the carrier and send `carrier_has_address: true`. |
| `shipping.not_booked` | parcel | The goods left, and the carrier knows no booking of this parcel: it will report nothing. | Follow it by hand; the next step you record clears this. |
| `shipping.carrier_disagrees` | parcel | It is over here (cancelled, returned or lost), and the carrier says something else: it took it, or delivered it. | Settle it with the carrier, then `POST …/close`. |
| `shipping.cash_reported_twice` | collection | Another amount was reported after one was recorded. The first one stays; the staff is told of each new amount (`also_told_minor`). | Compare with the carrier, then `POST …/check`. |
| `shipping.update_handed_over` | update | The update may already be recorded at a shop that split off or merged, and that shop does not answer. | Nothing while it waits: it goes on by itself when the shop answers. Refused after 60 days, or after 3 when every shop answered and none has this code: compare with the carrier, then correct the parcel by hand. |
| `shipping.update_undecided` | update | It is not certain which parcel this update is about: a shop that split off does not answer or cannot record it now, or after a merge parcels of two carrier accounts have the same code, or somebody typed the same code for parcels of two orders. | The staff is told after a day, and the overview counts it. It goes on by itself once that is clear: correct a code that was typed wrong (not possible once that parcel is over: then record by hand). Until then, and when it is refused after 60 days: ask the carrier and record the step and the cash by hand. |
| `shipping.update_too_old` | update | It tells something that happened more than 58 days ago (it came that late, or waited that long); whether it was already recorded is not known any more. With collected cash it waits until the staff was told, a day later. | Compare with the parcel and its payments; record by hand what is missing. |
| `shipping.update_amount_unreadable` | update | The carrier told an amount of cash that is not possible (below 0, or far too large). What else the update told was followed, unless its `state` is `refused`. | Ask the carrier what it collected and record it by hand. |
| `shipping.tracking_code_unknown` | update | No parcel has this tracking code. An update with collected cash says so after a day, the staff is told and the overview counts it; any update is refused after three days. | Look for a parcel whose code was typed wrong and correct it before the update is refused; after that, record the step and the cash by hand. |
