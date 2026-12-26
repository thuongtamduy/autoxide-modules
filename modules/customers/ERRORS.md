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
| `birth_date` | `child` | The person is under 16. Keeping a child's data needs the consent of a parent or guardian, which this module does not record. |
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
| <a id="customers.both_have_accounts"></a>`customers.both_have_accounts` | 409 | Both customers sign in with their own account, so they cannot be merged. | Keep both, or let the person delete one account. |
| <a id="customers.account_not_verified"></a>`customers.account_not_verified` | 409 | The merge would let an account see the other record, and nobody said it is the same person. | Check with the customer, then send `account_verified: true`. |
| <a id="customers.marks_out_of_reach"></a>`customers.marks_out_of_reach` | 409 | The customer that would go has a group or label of a unit that is not above the unit of the one that stays, so it cannot be kept. | Merge the other way round, or take the group and labels off first. |
| <a id="customers.import_conflict"></a>`customers.import_conflict` | 409 | Others kept adding or changing the same people during the import. | Send the file again: people already added are left out. |
| <a id="customers.export_too_large"></a>`customers.export_too_large` | 409 | More than 20000 customers, or 8 MiB, in one file. | Export in parts with `from` and `to`. |
