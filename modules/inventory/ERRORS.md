# Error codes of `inventory`

The `type` of every `inventory.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a
message. In a request with lines, `field` is `lines.<n>.<name>`, the first line being 0; in an imported file it is the name
of the column. The codes of `errors`:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `code` | `characters` | A warehouse code is 1 to 32 letters without accents, digits, `-` or `_`. |
| `name`, `note`, `key`, `version` | `required` | Must not be empty. `note` is needed when the reason is `other`. |
| `name`, `address`, `reference`, `note`, `lot`, `lines`, `variant_ids` | `length` | Too long, or too many; the message says how many are allowed. |
| `priority`, `low_threshold`, `quantity`, `counted`, `expected`, `received` | `range` | Outside the range in the message. Quantities are whole numbers. |
| `unit_cost` | `range`, `not_allowed` | Negative, or given on something else than a receipt. |
| `currency` | `invalid` | Not an ISO 4217 code. |
| `serves`, `kind`, `reason`, `level`, `status`, `direction` | `choice` | Not one of the values in the message. |
| `lot` | `required` | The variant is tracked by lot: name the lot. In a file, also when a row has dates without a lot. |
| `lot` | `not_tracked` | The variant is not tracked by lot, and this lot was never recorded. |
| `lot.expires_on` | `required` | A new lot of a variant tracked by expiry date needs it, or the date of manufacture when the catalog knows the shelf life. |
| `lot.expires_on` | `range` | Before the date of manufacture. |
| `to_warehouse_id` | `same` | The goods would go to the warehouse they leave. |
| `lines.<n>` | `repeated` | Named twice. |
| `lines.<n>.line_id` | `not_found`, `repeated` | Not a line of this transfer, or named twice. |
| `until` | `range` | Not in the future. |
| `key` | `format` | A key of a hold has letters, digits, `-`, `_`, `.` and `:` only, at most 96 characters. |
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
| <a id="inventory.site_not_found"></a>`inventory.site_not_found` | 404 | No website with this key. | Use a key of the tenant setting `content.sites`. |
| <a id="inventory.warehouse_code_taken"></a>`inventory.warehouse_code_taken` | 409 | Another warehouse of the tenant has the code, maybe one you cannot see. | Choose another code. |
| <a id="inventory.warehouses_full"></a>`inventory.warehouses_full` | 409 | The tenant has the most warehouses there can be. | Delete unused ones. |
| <a id="inventory.warehouse_in_use"></a>`inventory.warehouse_in_use` | 409 | The warehouse has a stock ledger, goods on their way to it or an open count. | Turn it off instead: the ledger has to stay. |
| <a id="inventory.warehouse_off"></a>`inventory.warehouse_off` | 409 | Goods were to be sent to a warehouse that is turned off. | Choose another, or turn it on. |
| <a id="inventory.not_stocked"></a>`inventory.not_stocked` | 409 | A service, digital goods or a bundle: it has no stock of its own. | For a bundle, use what it contains. |
| <a id="inventory.bundle_empty"></a>`inventory.bundle_empty` | 409 | The seller has not chosen what the bundle contains. | Fill in the bundle in the catalog. |
| <a id="inventory.not_enough_stock"></a>`inventory.not_enough_stock` | 409 | Less can be sold than was asked for; nothing was held. `errors` has an entry for each variant that is short, its `field` being the id. | Lower the quantity, or try later. |
| <a id="inventory.not_on_hand"></a>`inventory.not_on_hand` | 409 | Fewer goods are in the warehouse, or in the lot, than this takes out. | Check the numbers. In a stock count: count that line again. |
| <a id="inventory.held_for_orders"></a>`inventory.held_for_orders` | 409 | The goods are there but held for orders. | Send `take_held: true` (in an imported stock count: the column `take_held`) when they are really gone; those orders will lack them. |
| <a id="inventory.quantity_too_large"></a>`inventory.quantity_too_large` | 409 | The stock would pass 1,000,000,000,000. | Check the numbers. |
| <a id="inventory.lot_mismatch"></a>`inventory.lot_mismatch` | 409 | The lot is recorded in this warehouse with other dates. One number, one lot. | Correct the date, or give the lot another number. |
| <a id="inventory.opening_exists"></a>`inventory.opening_exists` | 409 | A row of opening stock names a variant (or lot) that already has a ledger there. | Correct it with a stock count. |
| <a id="inventory.hold_key_reused"></a>`inventory.hold_key_reused` | 409 | The key already holds other goods. | Use a new key. |
| <a id="inventory.hold_key_in_use"></a>`inventory.hold_key_in_use` | 409 | The key of the hold cannot be freed: the unit that sells is still here, or goods are still held. | Release the hold first. While the unit that sells is here, the key stays with the hold. |
| <a id="inventory.hold_closed"></a>`inventory.hold_closed` | 409 | The hold was let go or its time ran out. | Hold the goods again under a new key. |
| <a id="inventory.hold_incomplete"></a>`inventory.hold_incomplete` | 409 | The hold no longer has all its goods: a part was let go while the rest is held or already left, or a part is in a warehouse of a branch that became a tenant of its own. Nothing changed. | Release the hold, look at the `status` of its lines, and hold what is still needed under a new key. |
| <a id="inventory.hold_committed"></a>`inventory.hold_committed` | 409 | The goods already left the warehouse. | Record a return. |
| <a id="inventory.hold_not_committed"></a>`inventory.hold_not_committed` | 409 | A return for goods that never left. | Release the hold instead. |
| <a id="inventory.hold_owned"></a>`inventory.hold_owned` | 409 | The hold belongs to an order of this system. | Change the order. |
| <a id="inventory.goods_not_here"></a>`inventory.goods_not_here` | 409 | The goods were sold before they arrived, were lost while they were held, or arrived for orders that waited longer. Nothing was taken out. | Receive them first, or release the hold (or the one that waited longer). |
| <a id="inventory.returned_too_much"></a>`inventory.returned_too_much` | 409 | More comes back than went out, earlier returns included. | Check the numbers. |
| <a id="inventory.return_key_reused"></a>`inventory.return_key_reused` | 409 | The key was already used for a return of other goods of the same hold. Nothing came back. | Use a new key. |
| <a id="inventory.corrected_since_counted"></a>`inventory.corrected_since_counted` | 409 | Another stock count, a correction by hand or the same file already changed the stock of a counted line. | Count that line again; in a file, export it again. |
| <a id="inventory.transfer_closed"></a>`inventory.transfer_closed` | 409 | The transfer was already received or cancelled. | Read it again. |
| <a id="inventory.count_closed"></a>`inventory.count_closed` | 409 | The stock count was already posted or cancelled. | Start another. |
| <a id="inventory.count_empty"></a>`inventory.count_empty` | 409 | Nothing was counted. | Record lines first, or cancel it. |
| <a id="inventory.count_full"></a>`inventory.count_full` | 409 | One stock count holds at most 1000 lines. | Post it and start another. |
