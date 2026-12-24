# Error codes of `moderation`

The `type` of every `moderation.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a
message. For a file of keywords, `field` is `lines.<line of the file>.<column>`. The codes of `errors`:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `phrase`, `except` | `characters` | Something else than letters, digits, spaces and `- . / & '`, or it does not start and end with a letter or digit. A keyword is not a regular expression. |
| `phrase`, `except` | `length` | Longer than 80 characters, or fewer than 2 letters or digits; for `except`, also more than 20 entries. |
| `phrase`, `except` | `words` | More than 8 words. |
| `except` | `keyword` | The phrase does not contain the keyword, so it could never make a match harmless. |
| `group` | `choice` | Not the code of a group of default keywords (`GET /api/v1/moderation/defaults`). |
| `status` | `choice` | Not `open` or `dismissed`. |
| `provider` | `choice` | Not the code of a service in `GET /api/v1/moderation/ai/options`. |
| `model`, `api_key` | `characters` | Not the form such a name or key has. The value is never repeated in the answer. |
| `api_key` | `required` | The first time, and when the service changes, its key must be given. |
| `daily_limit` | `range` | Not from 1 to 20000. |
| `accept_notice` | `required` | Texts or pictures would begin to be sent, or go to another service: send the `version` of the notice the person read and accepted. |
| `lines.<n>` | `columns` | The first line does not name the columns, names one twice or an unknown one; or a line has more cells than columns. |
| `lines.<n>` | `quote` | A quote opened on this line is never closed. |
| `lines.<n>.phrase` | `duplicate` | The file has the keyword twice (case and diacritics do not count). |
| `lines.<n>.accents`, `lines.<n>.enabled` | `invalid` | Not `true` or `false`. |

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="moderation.item_not_found"></a>`moderation.item_not_found` | 404 | No entry with this id that you may see. Also when its record was corrected, moved to the trash or deleted since, or you may not read the record in its own module. | List the entries again. |
| <a id="moderation.keyword_not_found"></a>`moderation.keyword_not_found` | 404 | The shop has no keyword with this id. | List the keywords again. |
| <a id="moderation.keyword_exists"></a>`moderation.keyword_exists` | 409 | The shop has this keyword already; case and diacritics do not count. | Change that one (`PUT /api/v1/moderation/keywords/{id}`). |
| <a id="moderation.keywords_full"></a>`moderation.keywords_full` | 409 | The shop would have more than 500 keywords of its own. | Delete some first. |
| <a id="moderation.default_not_found"></a>`moderation.default_not_found` | 404 | No default keyword or group has this code. | Take the code from `GET /api/v1/moderation/defaults`. |
| <a id="moderation.ai_not_set_up"></a>`moderation.ai_not_set_up` | 409 | The shop never set up checks by an AI service. | Set them up (`PUT /api/v1/moderation/ai`). |
| <a id="moderation.ai_person_required"></a>`moderation.ai_person_required` | 403 | An agent, an app or another program tried to set up the AI service. Turning it on is a decision about personal data, for a person. | Have a person do it in the settings. |
| <a id="moderation.ai_limit_reached"></a>`moderation.ai_limit_reached` | 409 | The calls of today are used, so the test was not made. | Raise `daily_limit`, or test again tomorrow. |
