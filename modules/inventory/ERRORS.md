# Error codes of `inventory`

The `type` of every `inventory.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a
message. In a request with lines, `field` is `lines.<n>.<name>`, the first line being 0; in an imported file it is the name
of the column. The codes of `errors`:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `code` | `characters` | The code of a warehouse or supplier is 1 to 32 letters without accents, digits, `-` or `_`. |
| `name`, `note`, `key`, `version` | `required` | Must not be empty. `note` is needed when the reason is `other`. |
| `name`, `address`, `reference`, `note`, `lot`, `lines`, `variant_ids`, `serials` | `length` | Too long, or too many; the message says how many are allowed. At most as many serial numbers as goods on the line. |
| `priority`, `low_threshold`, `min_days_left`, `lead_days`, `quantity`, `counted`, `expected`, `received`, `extra_cost_minor` | `range` | Outside the range in the message. Quantities are whole numbers. `received` of a transfer line is at most what is still on its way, unless `accept_extra` is sent. |
| `reorder_to` | `range` | Not more than `low_threshold`: an order up to it has to end the shortage. |
| `low_threshold` | `required` | `reorder_to` was given without it. |
| `extra_cost_minor` | `needs_costs` | Freight and the like are shared out by value, so every line of the delivery needs a cost. |
| `location`, `tax_code` | `characters` | Characters that are not allowed, or too many; see the message. |
| `unit_cost`, `unit_cost_minor`, `total_cost_minor` | `range`, `not_allowed` | Negative, or so high that the line costs more than 100,000,000,000,000 of the smallest unit; given on something else than a receipt, or both of the two ways to say it. |
| `unit_cost_minor` | `required` | Setting costs: give it or `add_minor`, not both. |
| `currency` | `invalid`, `currency`, `hidden_costs` | Not an ISO 4217 code; not the currency the costs of these goods are counted in, which is the one of the shop; or a purchase has prices you may not see, so you may not change its currency. |
| `exchange_rate` | `invalid`, `range`, `required`, `not_allowed` | Not a decimal number, not more than 0, or so high that a line costs more than this system takes; missing for a purchase in another currency than the shop's; or given for one in the same currency. |
| `serves`, `kind`, `reason`, `level`, `status`, `direction` | `choice` | Not one of the values in the message. |
| `lot` | `required` | The variant is tracked by lot: name the lot. In a file, also when a row has dates without a lot. |
| `lot` | `not_tracked` | The variant is not tracked by lot, and this lot was never recorded. |
| `lot.expires_on` | `required` | A new lot of a variant tracked by expiry date needs it, or the date of manufacture when the catalog knows the shelf life. |
| `lot.expires_on` | `range` | Before the date of manufacture. |
| `to_warehouse_id` | `same` | The goods would go to the warehouse they leave. |
| `lines.<n>` | `repeated` | Named twice. |
| `lines.<n>.line_id`, `returned.<n>.line_id`, `reasons.<n>.line_id` | `not_found`, `repeated` | Not a line of this transfer, purchase or stock count, or named twice. |
| `lines.<n>.serials` | `required`, `not_found` | Receiving a part of a line whose pieces have serial numbers: name those that arrived, out of those that were sent. |
| `returned` | `serials_required`, `serial_not_found` | Settling a transfer: name the pieces that were found, out of those that were sent. |
| `deduct_extra` | `required` | Settling a transfer where more arrived than was sent: say whether to take that out of the warehouse it left. |
| `version` | `exact` | Receiving a purchase, or a transfer with `more_coming`: `*` is refused, or the same delivery sent twice would come in twice. |
| `until` | `range` | Not in the future. |
| `key` | `format` | A key of a hold has letters, digits, `-`, `_`, `.` and `:` only, at most 96 characters; the key of a part 60, that of a movement, transfer or purchase 100. |
| `variant_ids` | `invalid` | Not ids separated by commas. |
| `warehouse`, `sku` | `not_found` | In a file: no such warehouse you may use, or no such variant that it can have. |

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="inventory.warehouse_not_found"></a>`inventory.warehouse_not_found` | 404 | No warehouse with this id that you may use here. Also a warehouse that does not serve the unit that sells. | List the warehouses again. |
| <a id="inventory.variant_not_found"></a>`inventory.variant_not_found` | 404 | No variant with this id, or its product belongs to another branch, or is a draft of a unit above. | Look the variant up in the catalog. |
| <a id="inventory.stock_not_found"></a>`inventory.stock_not_found` | 404 | The warehouse never had this variant. | Treat it as nothing there. |
| <a id="inventory.lot_not_found"></a>`inventory.lot_not_found` | 404 | Goods were to leave a lot that is not recorded in this warehouse. | List the lots, or leave the lot out: the one that expires first goes first. |
| <a id="inventory.hold_not_found"></a>`inventory.hold_not_found` | 404 | No hold with this id or key. | List the holds again. |
| <a id="inventory.transfer_not_found"></a>`inventory.transfer_not_found` | 404 | No transfer with this id from or to a warehouse you may see. | List the transfers again. |
| <a id="inventory.count_not_found"></a>`inventory.count_not_found` | 404 | No stock count with this id. | List the stock counts again. |
| <a id="inventory.supplier_not_found"></a>`inventory.supplier_not_found` | 404 | No supplier with this id that you may see, or that the unit of the warehouse can use. | List the suppliers again, with `warehouse_id`. |
| <a id="inventory.purchase_not_found"></a>`inventory.purchase_not_found` | 404 | No purchase with this id for a warehouse you may see. | List the purchases again. |
| <a id="inventory.serial_not_found"></a>`inventory.serial_not_found` | 404 | No serial number with this id in a warehouse you may see. | List the serial numbers again. |
| <a id="inventory.needs_a_person"></a>`inventory.needs_a_person` | 403 | An AI agent, or a program over MCP, tried to correct stock (also by a receipt or issue whose reason cannot be proven, by taking held goods, by taking in more than was sent or ordered, or by naming costs when goods come in, by cancelling the rest of a transfer that was received in part), count in a file, set costs, remove serial numbers or free the key of a hold where nobody approves it. Over MCP nobody can, whoever is signed in. | Send it to the REST endpoint, where a person approves the call of an agent: `POST /inventory/adjustments`, `/costs`, `/counts/{id}/post`, `/transfers/{id}/settle`, `/serials/remove` or `/holds/{id}/free-key`. The rest of a transfer that was received in part: receive it without `more_coming`, then settle it. |
| <a id="inventory.site_not_found"></a>`inventory.site_not_found` | 404 | No website with this key. | Use a key of the tenant setting `content.sites`. |
| <a id="inventory.warehouse_code_taken"></a>`inventory.warehouse_code_taken` | 409 | Another warehouse of the tenant has the code, maybe one you cannot see. | Choose another code. |
| <a id="inventory.warehouses_full"></a>`inventory.warehouses_full` | 409 | The tenant has the most warehouses there can be. | Delete unused ones. |
| <a id="inventory.warehouse_in_use"></a>`inventory.warehouse_in_use` | 409 | The warehouse has a stock ledger, purchases, goods on their way to it or an open count. | Turn it off instead: the ledger has to stay. |
| <a id="inventory.warehouse_off"></a>`inventory.warehouse_off` | 409 | Goods were to be sent to a warehouse that is turned off. | Choose another, or turn it on. |
| <a id="inventory.not_stocked"></a>`inventory.not_stocked` | 409 | A service, digital goods or a bundle: it has no stock of its own. | For a bundle, use what it contains. |
| <a id="inventory.bundle_empty"></a>`inventory.bundle_empty` | 409 | The seller has not chosen what the bundle contains. | Fill in the bundle in the catalog. |
| <a id="inventory.not_enough_stock"></a>`inventory.not_enough_stock` | 409 | Less can be sold than was asked for; nothing was held. `errors` has an entry for each variant that is short, its `field` being the id. | Lower the quantity, or try later. |
| <a id="inventory.not_on_hand"></a>`inventory.not_on_hand` | 409 | Fewer goods are in the warehouse, or in the lot, than this takes out. | Check the numbers. In a stock count: count that line again. |
| <a id="inventory.held_for_orders"></a>`inventory.held_for_orders` | 409 | The goods are there but held for orders. | Send `take_held: true` (in an imported stock count: the column `take_held`) when they are really gone; those orders will lack them. |
| <a id="inventory.quantity_too_large"></a>`inventory.quantity_too_large` | 409 | The stock would pass 1,000,000,000,000. | Check the numbers. |
| <a id="inventory.cost_too_large"></a>`inventory.cost_too_large` | 409 | Setting costs: the goods in the lot would cost more than 9,000,000,000,000,000 of the smallest unit. Goods that come in never get this: the cost of the lot becomes unknown instead. | Check the cost and the currency. |
| <a id="inventory.cost_unknown"></a>`inventory.cost_unknown` | 409 | A cost is added to a lot in which the cost of some goods is not known. | Set `unit_cost_minor` for the lot first. |
| <a id="inventory.cost_below_zero"></a>`inventory.cost_below_zero` | 409 | What is taken off is more than the goods in the lot cost. | Check the amount: goods that already left cannot get cheaper. |
| <a id="inventory.key_reused"></a>`inventory.key_reused` | 409 | The `key` was already used in this warehouse for another movement, change of costs, transfer or purchase. Nothing was written. | Use a new key; the same key is only for sending the same thing again. |
| <a id="inventory.lot_mismatch"></a>`inventory.lot_mismatch` | 409 | The lot is recorded in this warehouse with other dates. One number, one lot. | Correct the date, or give the lot another number. |
| <a id="inventory.opening_exists"></a>`inventory.opening_exists` | 409 | A row of opening stock names a variant (or lot) that already has a ledger there. | Correct it with a stock count. |
| <a id="inventory.serials_required"></a>`inventory.serials_required` | 409 | More goods leave than there are without a serial number, so somebody has to say which pieces leave. Nothing was written. | Name them in `serials`; for an order, pick them first (`PUT /inventory/holds/{id}/serials`). |
| <a id="inventory.serial_not_here"></a>`inventory.serial_not_here` | 409 | The piece is not in this warehouse or lot, or was picked for another order. | `GET /inventory/serials?code=…` says where it is. |
| <a id="inventory.serial_in_stock"></a>`inventory.serial_in_stock` | 409 | The number is recorded for a piece that is in a warehouse, or on its way between two. | Check the number. If the other entry is a mistake, remove it there. |
| <a id="inventory.serial_in_other_lot"></a>`inventory.serial_in_other_lot` | 409 | The pieces picked for the order do not fit the goods that leave now: fewer leave than were picked, the lots held for it still have enough, or the lot of the piece has none free, is promised to earlier orders or cannot be sold. | Pick exactly the pieces that leave now. |
| <a id="inventory.more_serials_than_goods"></a>`inventory.more_serials_than_goods` | 409 | More pieces would have a number than there are goods. | Receive the goods first, or check the numbers. |
| <a id="inventory.serial_did_not_leave"></a>`inventory.serial_did_not_leave` | 409 | A piece that comes back did not leave with this order, is back already, came back before without its number, or more pieces are named than goods. | Look at the serial numbers of the hold: `GET /inventory/serials?hold_id=…`. |
| <a id="inventory.hold_key_reused"></a>`inventory.hold_key_reused` | 409 | The key already holds other goods. | Use a new key. |
| <a id="inventory.hold_key_in_use"></a>`inventory.hold_key_in_use` | 409 | The key of the hold cannot be freed: the unit that sells is still here, or goods are still held. | Release the hold first. While the unit that sells is here, the key stays with the hold. |
| <a id="inventory.hold_closed"></a>`inventory.hold_closed` | 409 | The hold was let go or its time ran out. | Hold the goods again under a new key. |
| <a id="inventory.hold_incomplete"></a>`inventory.hold_incomplete` | 409 | The hold no longer has all its goods: a part was let go while the rest is held or already left, or a part is in a warehouse of a branch that became a tenant of its own. Nothing changed. | Release the hold, look at the `status` of its lines, and hold what is still needed under a new key. |
| <a id="inventory.hold_committed"></a>`inventory.hold_committed` | 409 | The goods already left the warehouse. | Record a return. |
| <a id="inventory.hold_not_committed"></a>`inventory.hold_not_committed` | 409 | A return for goods that never left. | Release the hold instead. |
| <a id="inventory.hold_owned"></a>`inventory.hold_owned` | 409 | The hold belongs to an order of this system. | Change the order. |
| <a id="inventory.goods_not_here"></a>`inventory.goods_not_here` | 409 | The goods were sold before they arrived, were lost while they were held, or arrived for orders that waited longer. Nothing was taken out. | Receive them first, or release the hold (or the one that waited longer). |
| <a id="inventory.part_too_large"></a>`inventory.part_too_large` | 409 | More would leave with this part than is still held. Nothing left. | Look at the `lines` of the hold that are `held`. |
| <a id="inventory.part_key_reused"></a>`inventory.part_key_reused` | 409 | The key was already used for a part with other goods of the same hold. Nothing left. | Use a new key. |
| <a id="inventory.part_already_left"></a>`inventory.part_already_left` | 409 | The hold was to be changed to fewer goods than already left for it. | Ask for at least what left; take the rest back as a return. |
| <a id="inventory.returned_too_much"></a>`inventory.returned_too_much` | 409 | More comes back than went out, earlier returns included. | Check the numbers. |
| <a id="inventory.return_key_reused"></a>`inventory.return_key_reused` | 409 | The key was already used for a return of other goods of the same hold. Nothing came back. | Use a new key. |
| <a id="inventory.corrected_since_counted"></a>`inventory.corrected_since_counted` | 409 | The stock of a counted line was corrected after it was counted: by another stock count, by hand, by the same file, by goods written off (`damage`, `expired`, `other`), or because the difference of a transfer was settled or a transfer was cancelled. | Count that line again; in a file, export it again. |
| <a id="inventory.corrected_since_sent"></a>`inventory.corrected_since_sent` | 409 | Goods of a transfer are to return to the warehouse they left, or to be taken out of it, but its stock was corrected the same way after they were sent: a stock count, or a receipt or issue written by hand (`other`, `damage`, `expired`), may have covered them already. | A person has to decide this. Look at the ledger of that lot. If the correction covered the goods, leave them out (do not name them as `returned`, send `deduct_extra: false`; instead of cancelling, receive 0 of them and settle). If it did not, send `despite_correction: true`, which takes `inventory.adjust` at that warehouse. An AI agent can only send it to `/transfers/{id}/settle`, where a person approves the call. |
| <a id="inventory.transfer_closed"></a>`inventory.transfer_closed` | 409 | The transfer was already received, cancelled or handed over. | Read it again. |
| <a id="inventory.nothing_to_settle"></a>`inventory.nothing_to_settle` | 409 | The transfer has no difference: it is on its way, cancelled, arrived in full, or was settled already. | Read it again. While goods are on their way, receive or cancel. |
| <a id="inventory.supplier_code_taken"></a>`inventory.supplier_code_taken` | 409 | Another supplier of the tenant has the code, maybe one you cannot see. | Choose another code. |
| <a id="inventory.supplier_off"></a>`inventory.supplier_off` | 409 | The supplier is turned off. | Choose another, or turn it on. |
| <a id="inventory.purchase_closed"></a>`inventory.purchase_closed` | 409 | The purchase was received in full, closed or cancelled. | Read it again. For goods that come after all, make another purchase or a receipt. |
| <a id="inventory.purchase_started"></a>`inventory.purchase_started` | 409 | The currency of a purchase was to be changed after goods arrived. | Close it, and order the rest in a new purchase. |
| <a id="inventory.purchase_line_received"></a>`inventory.purchase_line_received` | 409 | A line was to be removed, or made smaller than what already arrived of it. | Keep the line with at least that many. |
| <a id="inventory.over_delivered"></a>`inventory.over_delivered` | 409 | More arrived than was ordered. Nothing was taken in. | Count again; send `accept_more: true` to take it in. |
| <a id="inventory.count_closed"></a>`inventory.count_closed` | 409 | The stock count was already posted or cancelled. | Start another. |
| <a id="inventory.count_empty"></a>`inventory.count_empty` | 409 | Nothing was counted. | Record lines first, or cancel it. |
| <a id="inventory.count_full"></a>`inventory.count_full` | 409 | One stock count holds at most 1000 lines. | Post it and start another. |
