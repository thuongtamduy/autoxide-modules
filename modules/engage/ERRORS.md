# Error codes of `engage`

The `type` of every `engage.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a
message.

## Shared

| `code` | Status | Meaning |
| ------ | ------ | ------- |
| <a id="engage.form_token_used"></a>`engage.form_token_used` | 400 | The `form_token` was already used for a different submission or sign-up (a token works once). Get a new token and send again; sending the same thing twice with one token is answered like the first time. |
| `antispam.…` | 400, 429 | From the core, on sending a form or subscribing without signing in: the `form_token` is missing, wrong or too old, or the challenge is not solved. Get a new token from `GET /api/v1/antispam/token` (`scope=engage:form` or `scope=engage:newsletter`) and send again. |
| <a id="engage.too_many_submissions"></a>`engage.too_many_submissions` | 429 | Too many submissions from this network address or account. Wait the seconds in `Retry-After`. |

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `value` | `choice` | A tenant setting `engage.…_enabled` is not `true` or `false`. |

## Forms

| `code` | Status | Meaning |
| ------ | ------ | ------- |
| <a id="engage.form_not_found"></a>`engage.form_not_found` | 404 | No form with this id or key, or you may not see it. |
| <a id="engage.form_key_taken"></a>`engage.form_key_taken` | 409 | The tenant already has a form with this key. |
| <a id="engage.forms_disabled"></a>`engage.forms_disabled` | 409 | The tenant setting `engage.forms_enabled` is `false`: no form of this website takes submissions. |
| <a id="engage.form_closed"></a>`engage.form_closed` | 409 | The form is closed. |
| <a id="engage.form_changed"></a>`engage.form_changed` | 409 | The fields or the retention time changed since the visitor loaded the form (`fields_version`). Load the form again, show it, then send: the visitor must see the current consent text. |
| <a id="engage.form_origin_not_allowed"></a>`engage.form_origin_not_allowed` | 403 | The `Origin` of the page is not in the form's `allowed_origins`. |
| <a id="engage.form_retention_needs_person"></a>`engage.form_retention_needs_person` | 403 | An AI agent tried to shorten `retention_days`, which deletes older submissions for good: a person must do it. |
| <a id="engage.form_submission_not_found"></a>`engage.form_submission_not_found` | 404 | No submission with this id, or you may not see it. |
| <a id="engage.form_export_too_large"></a>`engage.form_export_too_large` | 409 | More than 5,000 submissions (or 32 MiB) for one CSV file: export them in parts with `from` and `to`. |

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `fields`, `fields[i]…` | `required`, `length`, `invalid`, `duplicate`, `not_allowed`, `range` | The definition of a field is not valid; the message says how. |
| `fields`, `fields[i].required` | `consent_required` | The form can receive personal data and needs a required `consent` field with purpose `processing`. |
| `fields[i].required` | `consent_optional` | A `marketing` or `other` consent cannot be required. |
| `answers.<key>` | `required`, `consent_required` | The field needs an answer; the box must be ticked. |
| `answers.<key>` | `invalid`, `email`, `phone`, `date`, `choice`, `range`, `length` | The answer does not fit the field. |
| `answers.<key>` | `unknown` | The form has no such field. |
| `answers` | `length` | The answers together are over 64 KiB. |

## Newsletter

| `code` | Status | Meaning |
| ------ | ------ | ------- |
| <a id="engage.newsletter_disabled"></a>`engage.newsletter_disabled` | 409 | The tenant setting `engage.newsletter_enabled` is `false`: no new subscriptions. Confirming and unsubscribing still work. |
| <a id="engage.newsletter_confirm_page_missing"></a>`engage.newsletter_confirm_page_missing` | 409 | Nobody can subscribe until the tenant setting `engage.link.newsletter_confirm` names the confirmation page of the website. |
| <a id="engage.newsletter_purpose_unusable"></a>`engage.newsletter_purpose_unusable` | 409 | The purpose in the tenant setting `engage.newsletter_purpose` cannot take consent in the `privacy` module (unknown, turned off, no published notice, or not resting on consent). Nobody can subscribe and nothing is sent; unsubscribing works. Also the `error_code` of a campaign that paused or failed for it. |
| <a id="engage.newsletter_notice_changed"></a>`engage.newsletter_notice_changed` | 409 | The privacy notice changed between subscribing and pressing the link in the mail, or the website became another tenant with a notice of its own: the person has to read the new one and subscribe again. |
| <a id="engage.newsletter_import_needs_consent"></a>`engage.newsletter_import_needs_consent` | 409 | A list cannot be imported while `engage.newsletter_purpose` is set: each reader agrees to the privacy notice themselves. |
| <a id="engage.newsletter_export_too_large"></a>`engage.newsletter_export_too_large` | 409 | More than 20,000 subscriptions (or 8 MiB) for one CSV file: export them in parts with `from` and `to`. |
| <a id="engage.newsletter_link_invalid"></a>`engage.newsletter_link_invalid` | 404 | The token of a confirmation, preferences or unsubscribe link is wrong, too old, or no longer valid: nothing was changed. When the website that holds the data cannot be reached now, the answer is `tenant_maintenance` (503) or `tenant_suspended` (403) instead: try again later. |
| <a id="engage.newsletter_list_not_found"></a>`engage.newsletter_list_not_found` | 404 | No newsletter list with this id where you may read. |
| <a id="engage.newsletter_list_exists"></a>`engage.newsletter_list_exists` | 409 | Another list has this key. |
| <a id="engage.newsletter_too_many_lists"></a>`engage.newsletter_too_many_lists` | 409 | The unit already has 100 lists. |
| <a id="engage.newsletter_subscriber_not_found"></a>`engage.newsletter_subscriber_not_found` | 404 | No subscriber with this id where you may delete. |
| <a id="engage.newsletter_blocked_not_found"></a>`engage.newsletter_blocked_not_found` | 404 | No entry with this id in the do-not-send list where you may read. |
| <a id="engage.newsletter_list_in_use"></a>`engage.newsletter_list_in_use` | 409 | A campaign to the list is scheduled, being sent or paused. |
| <a id="engage.newsletter_campaign_not_found"></a>`engage.newsletter_campaign_not_found` | 404 | No campaign with this id where you may read. |
| <a id="engage.newsletter_campaign_status"></a>`engage.newsletter_campaign_status` | 409 | Not possible in the campaign's present state (changing one that was sent, pausing one that is not being sent…). |
| <a id="engage.newsletter_sender_incomplete"></a>`engage.newsletter_sender_incomplete` | 409 | The settings named in the message are not set (tenant settings, and the server's `AUTOXIDE_HTTP_PUBLIC_URL`, which must be `https`): the law asks for them in every newsletter. Also the `error_code` of a campaign that paused or failed for it. |
| <a id="engage.newsletter_schedule_owner_deleted"></a>`engage.newsletter_schedule_owner_deleted` | — | `error_code` of a scheduled campaign: the account of the person who scheduled it was deleted. |
| <a id="engage.newsletter_run_failed"></a>`engage.newsletter_run_failed` | — | `error_code` of a campaign that stopped after several tries because of a server fault. |
| <a id="engage.newsletter_tenant_changed"></a>`engage.newsletter_tenant_changed` | — | `error_code` of a campaign that was scheduled or being sent when its unit became a tenant of its own, or when its tenant was merged into another: readers agreed to the former sender. Check the sender's details and the list, then resume or schedule it again. |

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `lines.<line>`, `csv` | `columns`, `quote`, `length`, `empty` | The CSV file cannot be read: wrong column names, more cells than columns, a quote never closed, no line, or more than 5,000. |
| `email`, `subscribers[i].email`, `lines.<line>.email` | `email` | Not an email address. |
| `lists` | `length` | A sign-up names 1 to 20 lists. |
| `lists[i].key` | `other_site` | The lists of one sign-up belong to one website (unit). |
| `subscribe` | `conflict` | A list cannot be added while refusing every newsletter. The refusal in the same call took effect. |
| `lists[i].key` | `unknown` | No public list has this key. |
| `lists[i].consent` | `required` | The reader did not agree to this list. |
| `lists[i].consent_version` | `outdated` | The consent text changed since the form was shown: show the new text and ask again. |
| `key` | `format` | A list key is lower-case letters a-z and digits joined by `-`. |
| `name`, `description`, `consent_text`, `consent_source`, `source`, `note`, `subscribers` | `length` | Empty, too long, or with control characters. |
| `locale`, `channel`, `status` | `choice` | Not one of the accepted values. |
| `consented_at`, `received_at` | `future` | Later than now. |
| `at` | `range` | Not between now and a year ahead. |
| `body_html` | `too_large` | HTML over 80 KiB, or over 5,000 tags. |
| `email` (test mail) | `not_allowed` | Not the sender's address nor one of `engage.newsletter_test_emails`. |
| `email` (test mail) | `blocked` | The address is in the do-not-send list. |

## Comments

| `code` | Status | Meaning |
| ------ | ------ | ------- |
| <a id="engage.comments_off"></a>`engage.comments_off` | 409 | This website takes no comments (tenant setting `engage.comments_enabled`). Reading, reporting, deleting your own comments and moderating still work. |
| <a id="engage.comments_closed"></a>`engage.comments_closed` | 409 | The post takes no new comments: a moderator closed them, or the post was deleted. |
| <a id="engage.comments_person_required"></a>`engage.comments_person_required` | 403 | Only a person signed in to their own account writes comments, not an API key, an app or an agent. |
| <a id="engage.comments_verification_required"></a>`engage.comments_verification_required` | 403 | The account has not verified a Vietnamese mobile phone number itself (`POST /auth/me/phone`). |
| <a id="engage.comments_name_required"></a>`engage.comments_name_required` | 409 | Choose a name first (`PUT /engage/public/comments/me`). |
| <a id="engage.commenter_blocked"></a>`engage.commenter_blocked` | 403 | The account may not comment on this website at the moment. |
| <a id="engage.comment_entry_not_found"></a>`engage.comment_entry_not_found` | 404 | No published post or page with this id on this website, or (moderators) in your units. |
| <a id="engage.site_not_found"></a>`engage.site_not_found` | 404 | No website with this key in the tenant setting `content.sites`; or, for a request without `site`, the unit attached to the domain it came through no longer exists. |
| <a id="engage.comment_not_found"></a>`engage.comment_not_found` | 404 | No comment with this id that you may see, change or answer. |
| <a id="engage.comment_duplicate"></a>`engage.comment_duplicate` | 409 | The same text was sent by the same account under the same post in the last 24 hours. |
| <a id="engage.comment_not_editable"></a>`engage.comment_not_editable` | 409 | Its author can change a comment only in the first 15 minutes, while nobody has reported or refused it. |
| <a id="engage.comment_kept_by_law"></a>`engage.comment_kept_by_law` | 409 | The comment was taken down for breaking the law: its original is kept for 24 months. It can only be restored. |
| <a id="engage.comment_has_open_reports"></a>`engage.comment_has_open_reports` | 409 | Decide on the open reports before you delete the comment. |
| <a id="engage.comment_takedown_requested"></a>`engage.comment_takedown_requested` | 409 | A takedown request is open: take the comment down, or approve it with a `reason`. A comment already refused may stay refused, with a `reason`. |
| <a id="engage.comment_deleted_by_author"></a>`engage.comment_deleted_by_author` | 409 | The author deleted the comment and no report is open: nothing left to decide. |
| <a id="engage.comment_text_deleted"></a>`engage.comment_text_deleted` | 409 | The text of the comment was deleted: nothing left to decide. |
| <a id="engage.commenter_not_found"></a>`engage.commenter_not_found` | 404 | The account has no comment in your units, or was deleted. |
| <a id="engage.commenter_already_blocked"></a>`engage.commenter_already_blocked` | 409 | The account is already blocked at this unit: lift that block first. |
| <a id="engage.comment_block_not_found"></a>`engage.comment_block_not_found` | 404 | No block with this id in your units. |

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `body`, `display_name` | `required` | Empty, or nothing readable in it. |
| `body`, `display_name`, `note`, `reason`, `basis`, `reference` | `length` | Too long. |
| `body`, `display_name`, `note`, `reason`, `basis`, `reference` | `characters` | Control or invisible characters, or (names) letters of another alphabet made to look like Latin ones. |
| `reason`, `status`, `verdict`, `source` | `choice` | Not one of the listed values. |
| `reason`, `basis`, `reference`, `version` | `required` | Needed for this decision, block or request. |
| `urgent` | `source` | Only a request of the authorities can be urgent. |
| `received_at`, `days` | `range` | Out of the allowed range. |
| `entry_ids` | `format` | Not a list of 1 to 100 ids separated by commas. |
| `value` | `length` | The tenant setting `engage.comments_held_words` lists more than 300 words. |
