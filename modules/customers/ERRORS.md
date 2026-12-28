# Error codes of `customers`

The `type` of every `customers.…` problem links to the row of its `code` here (`Manifest::error_docs` in `src/lib.rs`). Branch on
`code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a message:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `name`, `recipient_name`, `line`, `body`, `description`, `source`, `q` | `length` | Empty, only spaces, or longer than the documented maximum. |
| the same | `characters` | Control or invisible characters (right-to-left overrides, zero-width…). |
| `email` | `email` | Not an email address. |
| `phone`, `recipient_phone` | `phone` | Not a phone number that can be written in international format. Vietnamese numbers may be typed `0912…`, `84912…` or `+84912…`. |
| `birth_date` | `date` | Not a past date written `YYYY-MM-DD`, or before 1900. |
| `birth_date` | `child` | The person is under 16. Keeping a child's data needs the consent of a parent or guardian, which this module does not record: they cannot join the loyalty programme either. Of somebody who takes part already: end their membership and erase their data. |
| `checked` | `person` | Sent by an AI agent, a service account or an app. Only a person can confirm whose email or phone it is. |
| `checked` | `version` | Sent without the version of the profile (`If-Match` is missing or `*`): the customer may have changed the email or phone since you read it. |
| `checked.N` | `choice` | Not `email` or `phone`. |
| `checked.N` | `missing` | The profile has no such email or phone number, so there is nothing to confirm. |
| `birth_date` | `required` | Joining the loyalty programme: how old the person is has to be known first. The date is not kept. |
| `birth_date`, `gender` | `not_collected` | The tenant setting `customers.collect_birth_date` or `customers.collect_gender` is off (the default). |
| `gender`, `status`, `take[n]` | `choice` | Not one of the documented values. |
| `locale` | `locale` | Not a language code such as `vi`. |
| `province_code`, `commune_code`, `line` | `required` | To move an address send the three together. |
| `province_code`, `commune_code`, `country` | `address.…` | Refused by the module `address`: unknown, no longer in force, or a commune of another province. |
| `add[n]`, `remove[n]` | `not_found` | Not a customer you can see. |
| `add[n]` | `unit` | The customer's unit is not the unit of the group or label, nor below it. |
| `add`, `remove` | `length` | More than 500 customers in one call. |
| `remove` | `exclusive` | A customer is in `add` too. |
| `remove_price_list` | `exclusive` | Sent together with `price_list_id`. |
| `source_id` | `same` | A customer cannot be merged into itself. |
| `csv` | `empty` / `too_long` | The file has no customer, or more than 5000. |
| `lines.1` | `columns` | The first line must name the columns: `name`, and any of `email`, `phone`, `birth_date`, `gender`, `locale`. |
| `lines.<n>` | `quote` / `columns` | A quote is never closed; more cells than columns. |
| `lines.<n>.<column>` | as above, `required`, `repeated` | The same rules for each cell; a customer needs an email address or a phone number, and each may be in the file once. |
| `starts_on` | `date` | Rules start on a day after today; only the very first may start today. |
| `ends_on` | `date` | Missing, or before `starts_on`: a promotion has to say when it ends (Commercial Law, Article 97). |
| `earn_points`, `earn_per_minor`, `point_value_minor`, `max_redeem_percent`, `min_redeem_points`, `expiry_months`, `tier_months`, `tier_keep_months`, `tiers.<n>.…`, `points` | `range` | Outside the range in the message. |
| `earn_points` | `law` | The fastest tier would give back more than half of what members pay (Circular 39/2025/TT-BCT, Article 3). |
| `tiers` | `length` | More than 10 tiers. |
| `tiers.<n>.threshold` | `order` | Not higher than the tier before it. |
| `tiers.<n>.name`, `tiers.<n>.tier_id` | `repeated` | Used by another tier. |
| `tiers.<n>.tier_id`, `tier_id` | `not_found` | Not a tier of earlier rules, or not one of the rules in force. |
| `tier_id` | `required` | `until` was sent without a tier. Send neither to take back a tier staff gave. |
| `currency`, `tier_basis`, `reason` | `choice` | Not one of the documented values. |
| `until` | `date` | Not a day from today on, within 10 years. |
| `agreed` | `required` | Must be `true`: the customer has read the terms and wants to take part. |
| `identity_number` | `required` / `not_collected` / `format` | Needed to join while the tenant setting `customers.collect_identity_number` is on (the default); refused while it is off; not 6 to 20 letters and digits. |
| `lines.N.customer` | `child` | The file would let this customer join, but by the date of birth of their profile they are under 16. Take the line out, or correct the profile. |
| `ages_checked` | `required` | The file lets customers join: say that none of them is under the age in the message. |
| `key` | `format` | Not 1 to 100 letters, digits, `-`, `_`, `.` or `:`. |
| `lines.<n>.customer` | `not_found` / `not_a_member` / `repeated` / `not_checked` | No such customer where you may look; does not take part yet and `enrol` was not sent; also on an earlier line; the address or number was typed by the owner of an account and nobody checked it: name them by id. |
| `lines.<n>.points` | `changed` | The file of this `key` already gave this customer another number. |

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="customers.customer_not_found"></a>`customers.customer_not_found` | 404 | No customer with this id where you may look. It may have been merged into another one or deleted. | Search for the customer again. |
| <a id="customers.address_not_found"></a>`customers.address_not_found` | 404 | This customer has no such address. | List the addresses again. |
| <a id="customers.group_not_found"></a>`customers.group_not_found` | 404 | No group with this id where you may look. | List the groups again. |
| <a id="customers.label_not_found"></a>`customers.label_not_found` | 404 | No label with this id where you may look. | List the labels again. |
| <a id="customers.note_not_found"></a>`customers.note_not_found` | 404 | There is no such note about this customer. | List the notes again. |
| <a id="customers.profile_not_found"></a>`customers.profile_not_found` | 404 | The signed-in person has no profile here yet. | Save it with `PATCH /api/v1/customers/me`. |
| <a id="customers.own_session_required"></a>`customers.own_session_required` | 403 | `/me…` is for the person themselves, signed in: not an API key, app, AI agent or support staff. | Sign the person in. Staff use the endpoints with an id. |
| <a id="customers.email_taken"></a>`customers.email_taken` | 409 | Another customer of the tenant holds this email address, maybe in a unit you cannot see. | Search for it. If that record has a `user_id`, its owner typed the data: make sure it is the same person before you add anything to it. Not found: ask someone who sees the whole organization. |
| <a id="customers.phone_taken"></a>`customers.phone_taken` | 409 | As above, for the phone number. | As above. |
| <a id="customers.too_many_addresses"></a>`customers.too_many_addresses` | 409 | A customer has at most 50 addresses, also after a merge. | Delete addresses that are no longer used. |
| <a id="customers.too_many_notes"></a>`customers.too_many_notes` | 409 | A customer has at most 500 notes, also after a merge. | Delete old notes. |
| <a id="customers.too_many_labels"></a>`customers.too_many_labels` | 409 | A customer has at most 50 labels, also after a merge. | Take one off first. |
| <a id="customers.group_name_taken"></a>`customers.group_name_taken` | 409 | The unit already has a group with this name, whatever the case. | Choose another name. |
| <a id="customers.label_name_taken"></a>`customers.label_name_taken` | 409 | The unit already has a label with this name, whatever the case. | Choose another name. |
| <a id="customers.group_in_use"></a>`customers.group_in_use` | 409 | Customers are still in the group; deleting it would change their prices. | Take them out with `POST …/groups/{id}/members`. |
| <a id="customers.both_have_accounts"></a>`customers.both_have_accounts` | 409 | Both customers sign in with their own account, so they cannot be merged. | When one account is not used here any more, detach it (`DELETE /customers/{id}/account`), then merge. |
| <a id="customers.no_account"></a>`customers.no_account` | 409 | No account signs in to this customer, so none can be detached. | Nothing to do: merge the records. |
| <a id="customers.loyalty_would_be_lost"></a>`customers.loyalty_would_be_lost` | 409 | The customer has points (or owes some), a tier, spending that counts for one, or an unfinished order; deleting the record loses it. | Merge two records of one person instead. To delete it all the same, send `lose_loyalty: true`. |
| <a id="customers.account_not_verified"></a>`customers.account_not_verified` | 409 | The merge would let an account see the other record, or one of the two belonged to an account that was detached and has an email or phone no person of the shop wrote or checked; and nobody said it is the same person. | Check with the customer, then send `account_verified: true`. |
| <a id="customers.marks_out_of_reach"></a>`customers.marks_out_of_reach` | 409 | The customer that would go has a group or label of a unit that is not above the unit of the one that stays, so it cannot be kept. | Merge the other way round, or take the group and labels off first. |
| <a id="customers.import_conflict"></a>`customers.import_conflict` | 409 | Others kept adding or changing the same people during the import. | Send the file again: people already added are left out. |
| <a id="customers.export_too_large"></a>`customers.export_too_large` | 409 | More than 20000 customers, or 8 MiB, in one file. | Export in parts with `from` and `to`. |
| <a id="customers.no_public_loyalty"></a>`customers.no_public_loyalty` | 404 | There is no loyalty programme today. | Hide the page of the programme. |
| <a id="customers.not_taking_part"></a>`customers.not_taking_part` | 404 | The signed-in buyer does not take part in the loyalty programme, or left it. | Offer them to join: `POST /api/v1/customers/me/membership`. |
| <a id="customers.not_a_member"></a>`customers.not_a_member` | 404 | This customer does not take part in the loyalty programme, or left it. | Enrol them once they agreed to the terms. |
| <a id="customers.no_loyalty_program"></a>`customers.no_loyalty_program` | 409 | No rules are in force today, or the programme has ended and takes nobody in. | Write rules: `POST /api/v1/customers/loyalty/versions`. |
| <a id="customers.loyalty_version_not_found"></a>`customers.loyalty_version_not_found` | 404 | There are no such rules. | List the rules again. |
| <a id="customers.loyalty_version_started"></a>`customers.loyalty_version_started` | 409 | These rules are in force, or were: members rely on them. | Write new rules for a later day. |
| <a id="customers.loyalty_next_rules_worse"></a>`customers.loyalty_next_rules_worse` | 409 | After this change, the rules that start on `day` would take away something the rules before them promise to members, and their `worse_reason` does not cover it. | Delete those rules, make this change, then add them again: the answer names what they take away, and `worse_reason` says why the law allows it. A tier that only the deleted rules had cannot come back under its `tier_id`: send it without, and point what used the old id (programmes of `promotions`) to the new one. |
| <a id="customers.loyalty_day_taken"></a>`customers.loyalty_day_taken` | 409 | Other rules start on that day. | Change those, or take another day. |
| <a id="customers.too_many_loyalty_versions"></a>`customers.too_many_loyalty_versions` | 409 | 20 sets of rules already wait for their first day. | Delete one that did not start. |
| <a id="customers.not_enough_points"></a>`customers.not_enough_points` | 409 | You take more points than the customer has. | Read the balance again and take less. |
| <a id="customers.balance_unclear"></a>`customers.balance_unclear` | 409 | Only in `missed` of an import of points: the record of another line of the file was merged into this customer after its points were added, so these may be the points of this line or of the other one; or a file of the same `key` gave them other points meanwhile. Nothing was added now. | Look at their points: they may already have those of this line. Add by hand only what is missing. |
| <a id="customers.points_key_reused"></a>`customers.points_key_reused` | 409 | This `key` already changed the points of this customer in another way (another number, reason or note). | Use a new key for a new change. |
| <a id="customers.points_not_usable"></a>`customers.points_not_usable` | 409 | The order cannot take that many points: the balance, the smallest number of points of an order, the share points may pay, the limit of the law on discounts, or the plan of the tenant does not include this module any more. The message says how many it takes now. | Show the price again (`points.usable` of the quote; `points` is `null` for who is not a member, and where the programme is not open). |
| <a id="customers.points_changed"></a>`customers.points_changed` | 409 | Between the price and the order the points were used, expired or came back, or this attempt was already given up. | Show the price again. |
| <a id="customers.import_needs_person"></a>`customers.import_needs_person` | 403 | An AI agent sent a file of balances. | A person sends the file. |
