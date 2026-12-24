# Error codes of `menus`

The `type` of every `menus.…` problem links to the row of its `code` here (`Manifest::error_docs` in
`src/lib.rs`). Branch on `code`, never on the text; the message is in the language of `Accept-Language`.

A value that is not valid is a `422` with `errors`, one entry per problem, each with its `field`, a `code` and a
message. The codes of `errors` for the items of a menu:

| `field` | `code` | Meaning |
| ------- | ------ | ------- |
| `url` | `link` | The address is not `http://…`, `https://…`, `mailto:` (one plain address, no `?subject=`, no `%`), `tel:` (an optional `+` and 3 to 20 digits, groups split by `-` or `.`) or a path starting with a single `/`. `javascript:`, `data:`, `//other.site`, spaces and control characters are refused. |
| `url` | `length` | The address is empty or longer than 2048 characters. |
| `url` | `exclusive` | An item points to `url` or to `entry_id`, not both. With neither it is a heading. |
| `term_id` | `exclusive` | `term_id` was sent together with `url` or `entry_id`: an item points to one thing. |
| `catalog` | `exclusive` | `catalog` was sent together with `url`, `entry_id` or `term_id`: an item points to one thing. |
| `catalog` | `not_found` | There is no such product, category, brand or collection at the unit of the menu or above it, or you may not see it: it is not shown on the website and you do not have `catalog.read` where it is. |
| `catalog` | `unsupported` | The server runs without the module `catalog`. |
| `catalog.kind` | `choice` | Not `product`, `category`, `brand` or `collection`. |
| `catalog` | `invalid` | The tool `add_menu_item` or `update_menu_item` got a `catalog` that is not an object with `kind` and `id`. |
| `heading` | `exclusive` | `heading: true` (turn into a heading) was sent together with `url`, `entry_id`, `term_id` or `catalog`. |
| `icon` / `highlight` | `choice` | The value is not in the fixed list (an empty string clears it). |
| `label` | `length` | The label is empty, longer than 200 characters, or has control or invisible characters (right-to-left overrides `U+202A–202E`, isolates `U+2066–2069`, zero-width `U+200B–200F`, `U+2060–2064`, `U+FEFF`, `U+00AD`…). |
| `badge.text` | `length` | The text is empty, longer than 40 characters, or has control or invisible characters. |
| `badge.tone` | `choice` | The tone is not `sale`, `brand`, `new` or `neutral`. |
| `badge.until` | `range` | `until` is not later than `from`. |
| `badge` | `exclusive` | `badge` was sent together with `remove_badge`. |
| `feature.title` | `length` | The title is empty, longer than 100 characters, or has control or invisible characters. |
| `feature.summary` | `length` | The summary is longer than 300 characters or has control or invisible characters. |
| `feature.url` | `link` / `length` | The link breaks the same rules as the `url` of an item. |
| `feature` | `exclusive` | `feature` was sent together with `remove_feature`. |
| `badge` / `feature` | `invalid` | The tool `add_menu_item` or `update_menu_item` got a `badge` or `feature` that is not an object of the expected fields. |
| `entry_id` | `not_found` | The post or page does not exist. |
| `term_id` | `not_found` | The category or tag does not exist, or has no name in the language of the menu. |
| `auto_children` | `range` | More than 50 (use 0 to turn it off). |
| `auto_children` | `unsupported` | `auto_children` on an item that does not point to a category (a tag, post, page, link or heading has no sub-categories to list). |
| `parent_id` | `not_found` | The parent is not an item of this menu. |
| `parent_id` | `cycle` | A move under the item itself or one of its sub-items. |
| `parent_id` | `depth` | The menu would be deeper than 4 levels. |
| `items` | `invalid` | The tool `replace_menu_items` got `items` that is not a list of `{id, children}` objects. |
| `items` | `limit` | A menu holds at most 200 items. |
| `items` | `duplicate` / `unknown` / `missing` / `depth` | The tree sent to `PUT …/layout` lists an item twice or not in the menu, leaves one out, or is deeper than 4 levels. |

| Code | Status | Meaning | What to do |
| ---- | ------ | ------- | ---------- |
| <a id="menus.menu_not_found"></a>`menus.menu_not_found` | 404 | No menu with this id in your tenant. | List menus again to find the right id. |
| <a id="menus.item_not_found"></a>`menus.item_not_found` | 404 | No item with this id in this menu. | Read the menu again. |
| <a id="menus.menu_exists"></a>`menus.menu_exists` | 409 | The unit of the organization tree (website) already has a menu for this location and language. | Edit that menu, or choose another location, language or unit. |
| <a id="menus.locale_not_allowed"></a>`menus.locale_not_allowed` | 400 | The language of the new menu is not in the website's list (`menus.locales` tenant setting, or `APP_MENUS_LOCALES`). | Use one of the languages named in the message, or ask an administrator to enable the language. |
| <a id="menus.public_menu_not_found"></a>`menus.public_menu_not_found` | 404 | The public endpoint has no menu for this location and language. The language asked for has no menu and neither has the default language (`menus.default_locale` tenant setting, or `APP_MENUS_DEFAULT_LOCALE`). | Check `location`; create the menu in the default language. |
| <a id="menus.site_invalid"></a>`menus.site_invalid` | 400 | The public endpoint got a `site` that is not a website key (lower-case letters a-z, digits and `-`, at most 40 characters; not empty). | Send the key as written in the tenant setting `content.sites`. |
| <a id="menus.site_not_found"></a>`menus.site_not_found` | 404 | The public endpoint got `site=<key>` and the tenant setting `content.sites` does not name that website (or the key is malformed, or its unit of the organization tree no longer exists). Without `site`: the unit attached to the domain of the request no longer exists. | Check the key the website sends, or add the website to `content.sites`. |
