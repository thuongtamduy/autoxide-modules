# Error codes of `promotions`

The `type` of every `promotions.…` problem links to the row of its `code` here (`Manifest::error_docs` in `src/lib.rs`). Branch on
`code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a message:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `name`, `title`, `terms`, `note` and other text | `length`, `characters` | Empty, only spaces, too long; control or invisible characters. |
| `benefit.<name>`, `gifts` | `required`, `not_used` | The kind of promotion needs this field; it belongs to another kind. |
| `benefit.percent`, `max_percent` | `percent` | Not a number above 0 and up to 100 with at most two decimals. |
| `benefit.tiers`, `benefit.tiers.<n>` | `length`, `order`, `one_of` | No or too many steps; not from small to large; not exactly one of `percent` and `price_minor`. |
| `include.<n>.id`, `exclude.<n>.id`, `gifts.<n>.id` | `not_found` | Not something the unit of the promotion can sell and you may see. |
| `min_amount_minor`, `priority`, `max_uses`, `quantity` and other numbers | `range` | Outside the documented range. |
| `ends_at` | `range` | Not after `starts_at`, or more than 3 years after it. |
| `reason` | `required`, `choice` | A running promotion stops only with a reason; not one of the documented ones. |
| `notified_on` | `future` | Later than today. |
| `code`, `prefix`, `key`, `exclusion_group`, `variant_ids` | `format` | Not written the documented way. |
| `exemption` | `gifts_not_named` | `gift_at_cost` needs each gift named as a product or a variant, not as a category, a brand or everything. |
| `status`, `trigger`, `exemption`, `benefit.kind` and other choices | `choice` | Not one of the documented values. |
| `lines`, `codes`, `group_ids`, `include` | `length`, `repeated` | None or too many; the same one twice. |
| `customer_id` | `not_found` | No such customer. |

While buyers look at a cart nothing is refused: `refused_codes` of the quote has a `reason` for each code that gives nothing: `not_usable`,
`not_combined`, `no_delivery_fee`, `too_many_attempts`, and for a promotion the website lists also `no_goods`, `below_minimum`, `buy_more`,
`gift_missing`, `used_up`, `sign_in`, `not_for_buyer`, `not_first_order`.

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="promotions.program_not_found"></a>`promotions.program_not_found` | 404 | No promotion with this id where you may look; for a website: none that is listed and holds now; for a unit: none that reaches it. | Check the id. A promotion of a unit above yours is listed at `GET /promotions/units/{org_id}/programs`. |
| <a id="promotions.code_not_found"></a>`promotions.code_not_found` | 404 | No discount code like this in a promotion whose codes you may see. | Check the code or the id. |
| <a id="promotions.batch_not_found"></a>`promotions.batch_not_found` | 404 | No batch of codes with this id where you may look. | List the batches again. |
| <a id="promotions.site_not_found"></a>`promotions.site_not_found` | 404 | The tenant setting `content.sites` has no such website. | Check the `site` parameter. |
| <a id="promotions.person_required"></a>`promotions.person_required` | 403 | What the shop declares about the law is stated by a signed-in person: not by an API key, app or AI agent. | Ask a person who holds `promotions.publish` to do it. |
| <a id="promotions.costs_of_all_units_needed"></a>`promotions.costs_of_all_units_needed` | 403 | `gift_at_cost` for a gift is compared with what the gift cost in any warehouse the unit sells from, and you may see costs at the root unit only. | Ask a person who holds `inventory.costs.read` at the root unit with the units below it to state it. |
| <a id="promotions.import_needs_person"></a>`promotions.import_needs_person` | 403 | An AI agent tried to import discount codes from a file, which would go around the approval that adding codes needs. | Let the agent add codes with `create_code` or `create_code_batch`, or a person import the file. |
| <a id="promotions.not_ready"></a>`promotions.not_ready` | 409 | The promotion cannot be turned on yet. `errors` has one entry per reason with the codes of `GET /promotions/programs/{id}/check`, which also gives the legal basis. | Put right what blocks, then turn it on again. |
| <a id="promotions.program_running"></a>`promotions.program_running` | 409 | It is turned on, so it cannot be changed: buyers see it. | Pause it first. |
| <a id="promotions.program_finished"></a>`promotions.program_finished` | 409 | It was ended, for good. | Make a new promotion. |
| <a id="promotions.program_not_active"></a>`promotions.program_not_active` | 409 | Only a promotion that is turned on can be paused. | Nothing to do. |
| <a id="promotions.program_was_active"></a>`promotions.program_was_active` | 409 | A promotion that was turned on once stays on record: orders refer to it. | End it instead of deleting it. |
| <a id="promotions.too_many_active"></a>`promotions.too_many_active` | 409 | The unit has 200 promotions turned on that are not over. | End those no longer needed. |
| <a id="promotions.program_needs_no_code"></a>`promotions.program_needs_no_code` | 409 | Codes only belong to a promotion whose `trigger` is `code`. | Change the `trigger` while it is a draft or paused. |
| <a id="promotions.code_exists"></a>`promotions.code_exists` | 409 | The code is taken, perhaps by a promotion you cannot see: codes are unique in the whole organization. | Choose another code. |
| <a id="promotions.batch_key_used"></a>`promotions.batch_key_used` | 409 | The same `key` was used for a batch with other values. | Use a new key for another batch. |
| <a id="promotions.too_many_codes"></a>`promotions.too_many_codes` | 409 | A promotion has at most 1000000 codes, those still being made included. | Make another promotion. |
| <a id="promotions.code_not_usable"></a>`promotions.code_not_usable` | 409 | The code gives nothing here. One answer for every reason, so that nobody can find out which codes exist: unknown, off, expired, used up, not started, not for this buyer or these goods. | Take the code out, or correct it. |
| <a id="promotions.code_not_combined"></a>`promotions.code_not_combined` | 409 | The code is right, but the order already has a better discount it cannot be combined with. | Take the code out. |
| <a id="promotions.offer_changed"></a>`promotions.offer_changed` | 409 | Between the quote and the order a promotion ended, was turned off, or its last use or money went to another order. | Show a new quote. |
| <a id="promotions.too_many_attempts"></a>`promotions.too_many_attempts` | 429 | Too many different wrong codes in an hour: 20 for a person, an address, or one cart behind the server of a website; 20000 for that server. Right codes are refused too until then. | Wait `Retry-After` seconds, or order without a code. |
| <a id="promotions.amount_too_large"></a>`promotions.amount_too_large` | 409 | The amounts of the basket do not fit. | Lower the quantities. |
