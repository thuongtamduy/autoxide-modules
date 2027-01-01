# Nâng core

Mỗi bản core mới (hay mốc commit mới) là **một việc riêng**, một phiên, không gộp với việc tính năng. Core ở `0.x` không
giữ tương thích (`docs/COMPATIBILITY.md` của core): bản nào cũng có thể đổi API Rust, migration chưa phát hành, tên cấu
hình — ghi chú nâng cấp nằm trong `CHANGELOG.md` của core.

## Vì sao nâng được

- Core ghim **một chỗ**: các dòng `autoxide`, `autoxide-…` (kernel, bộ đồ thử, và những module của core mà module ở đây dùng `api`, hay test của `server` cần) trong `[workspace.dependencies]` của
  `Cargo.toml`, cùng một mốc. CI đọc mốc từ đó (`scripts/core-ref.sh`).
- Module chỉ dùng **API ổn định** của core (`xtask/stable-surface.txt`, `docs/COMPATIBILITY.md` mục "Rust API for
  modules"), không dùng `autoxide_kernel::unstable::…` (ngoại lệ ghi ở `docs/DECISIONS.md`).
- `cargo autoxide check` đúng mốc mới chỉ ra chỗ vi phạm luật mới của core, kèm cách sửa.

## Các bước

Để có thư viện dựng sẵn của mốc mới, trước khi bắt tay vào: chạy workflow `core-libs` với mốc đó (chừng 20 phút):
`gh api -X POST repos/<chủ>/<repo>/actions/workflows/core-libs.yml/dispatches -f ref=main -f "inputs[tag]=v0.2.0"`.
Mốc mới bỏ một feature hay một crate mà `main` còn khai thì workflow này hỏng: bỏ qua, gói sẽ có khi push nhánh `claude/core-*`. Đổi mốc xong (bước 1) thì `rm -rf target && scripts/core-libs.sh fetch`. Push nhánh `claude/core-*` đổi `Cargo.lock` cũng tự
dựng gói.

1. **Đổi mốc** (phần máy móc, giống nhau mọi phiên):

   ```bash
   scripts/upgrade-core.sh v0.2.0          # hay một commit đầy đủ của core
   ```

   Script đổi mọi dòng `autoxide*`, lấy `Cargo.lock` của core ở mốc mới rồi `cargo update --workspace`, cài
   `cargo autoxide` đúng mốc, chép `CHANGELOG.md` của core vào `target/core-upgrade/` và in vị trí các mục cần đọc.
   Mốc mới bỏ một feature mà `modules/*/Cargo.toml` còn bật thì `cargo update` trong script báo lỗi: đọc mục Breaking trước, gỡ feature đó rồi chạy lại script.
2. **Đọc ghi chú:** mọi mục `### Upgrade notes` và `### Breaking (Rust)` của **mọi bản** từ sau mốc cũ tới mốc mới
   (không chỉ bản mới nhất). Ghi lại những điều chạm module này.
3. **Luật của core:** `cargo autoxide check modules` — sửa từng vi phạm theo "how to fix".
4. **Sửa code** theo ghi chú: `cargo clippy --workspace --all-targets` tới khi sạch (không chạy `cargo check` hay
   `cargo build` trước: clippy làm cả việc đó); đổi tên cấu hình / API theo
   changelog; cập nhật `.env.example` nếu core đổi cấu hình.
   Rồi chạy `scripts/same-features.py`: nó nêu thư viện nào (cả core) bị dựng lại khi đổi giữa `-p <module>` và cả
   workspace, và cách sửa.
5. **Test:** `./check.sh` trên SQLite, từng gói một (`CHECK_PACKAGE=<crate>`); PostgreSQL để CI chạy (`full=true`).
6. **Nâng database đã có dữ liệu ở mốc cũ:** `scripts/upgrade-check.sh <commit cuối dùng mốc cũ>` — dựng
   chương trình ở commit cũ, tạo database SQLite (có `POSTGRES_URL` thì cả PostgreSQL), rồi `migrate up` bằng chương trình mới và kiểm không
   còn migration chờ.
7. **Ghi lại:** sửa mốc nêu trong comment của `Cargo.toml` và trong `docs/DECISIONS.md`; điều gì đổi cách làm thì ghi `docs/DECISIONS.md`;
   yêu cầu lên core đã được core làm thì xoá khỏi `docs/CORE-REQUESTS.md` và bỏ phần tạm trong module.
8. Commit một lần ("Nâng core lên …"), CI xanh.

## Việc riêng của từng mốc

Điều người vận hành và người viết bộ nối phải biết khi lên mốc đó, ngoài ghi chú của core.

### v0.13.0

Nâng mốc không bắt module nào ở đây đổi bảng hay đổi code; core không có migration mới.

Trên mốc này, `catalog`, `content`, `menus`, `shipping` khai loại bản ghi có gắn file:

- **`GET /api/v1/files?attached_to=…` và `GET /files/{id}/usages`** chỉ kể bản ghi mà người gọi xem được (`DECISIONS.md`, mục "Cách làm"). Người chỉ có quyền ở một nhánh, API key gắn đơn vị thì lấy ảnh, file của bản ghi ở endpoint của module giữ nó.
- **Event về lệnh ẩn của `catalog`** (`catalog.product_restricted`, `…_restriction_lifted`, `catalog.category_…`, `catalog.restriction_evidence_erased`) đổi khoá (`subject`) từ sản phẩm, danh mục sang `catalog.restriction:<id lệnh>`; tên và nội dung giữ nguyên. Bộ nối lọc theo khoá thì chuyển sang đọc `target_id`. Hai event mới `catalog.product_visibility_changed`, `catalog.category_visibility_changed` mang khoá của chính bản ghi.
- **Event về lệnh ẩn của `content`** (`content.entry_restricted`, `content.entry_restriction_lifted`, `content.restriction_content_erased`) cũng vậy: khoá đổi từ bài sang `content.restriction:<id lệnh>`, bộ nối lọc theo khoá thì đọc `entry_id`. Event mới `content.entry_visibility_changed` mang khoá của bài. `content.schedule_canceled` do bài bị ẩn thì người làm là hệ thống.
- **Trang hoạt động của bài, chuyên mục:** `GET /api/v1/kernel/records/content.entry/<id>/activity`, `…/content.term/<id>/activity`, cho người có `content.read` trên cả khách.
- **Người vận hành đã từng ẩn nội dung vì lý do pháp lý:** lệnh ra trước lúc đổi bản vẫn nằm ở trang hoạt động của bài, sản phẩm, danh mục, kèm người ra lệnh, vì nhật ký không sửa lại; ai có quyền đọc module trên cả khách mở được.
- **Bộ quét nội dung** thôi nghe các event ẩn, gỡ ẩn cũ của `catalog` và `content`: lệnh vừa ra ngay trước lúc đổi bản mà event chưa giao thì bản ghi đó không được quét lại. Đợi hàng event trống rồi mới đổi bản, hay quét lại từ đầu.

Người vận hành:

- **Nên nâng sớm:** bản ghi chia sẻ cho một đơn vị thôi tới được việc đang chờ và file đã xuất của người đã rời đơn vị đó. Module ở đây không chia sẻ bản ghi; điều này chạm dữ liệu của core và của module ngoài repo này.

Người viết ứng dụng:

- **Trang hoạt động của bản ghi** (`GET /api/v1/kernel/records/{kind}/{id}/activity`): `404 kernel.record_not_found` khi module không nêu bản ghi cho người gọi; dòng chia sẻ chỉ hiện với người xem được danh sách chia sẻ; ai đã đọc dữ liệu nhạy cảm chỉ còn ở `GET /audit`.
- **`GET /api/v1/kernel/records/types`** không còn trường `has_children`.

Người viết module ngoài repo này:

- Khai loại bản ghi bằng `autoxide_kernel::resource::{ResourceResolver, Resource}`, không cần feature `unstable`; `ResourceResolver` còn một hàm bắt buộc `resolve`, luôn nhận người gọi.

### v0.12.0

Không module nào ở đây đổi bảng. Core thêm cột, chỉ mục và một bảng nhãn file (`files`, `auth`, yêu cầu duyệt), không dựng lại bảng nào.

Người vận hành:

- **Gỡ ẩn qua MCP khi khách đang chỉ đọc** (`lift_restriction` của `content`, `lift_catalog_restriction` của `catalog`): nay xin, duyệt và chạy được như lúc thường. Gỡ ẩn kèm đăng, xoá bản gốc hay chứng cứ thì vẫn `403 tenant_read_only` và nằm chờ. Từ chối thì lúc nào cũng được.
  Cùng luật đó cho agent ở REST (gỡ ẩn) và cho việc xoá theo yêu cầu của người có dữ liệu ở `engage` (bình luận, người đăng ký, bài gửi qua form): người duyệt bấm được cả lúc khách chỉ đọc.
  Yêu cầu xin TRƯỚC khi nâng thì vẫn chờ tới khi khách hết chỉ đọc: muốn làm ngay thì từ chối nó rồi để bên gọi xin lại.
- **Thư không đi được ngay lần đầu** (địa chỉ hỏng, đang bị chặn, thiếu cài đặt gửi) không còn giữ chỗ chống trùng trong `mail`. Các module không có nút gửi lại và không tự gửi lại: thư đơn hàng, thư báo form, bản tin không vì thế mà tới hai lần.
  Người nhận của một đợt bản tin mà thư bị trả lại vẫn là `failed`, gửi đợt khác mới tới họ.
- **Bắt buộc đăng nhập hai bước** (`auth.require_mfa`) bị từ chối khi chưa quản trị viên nào bật hai bước (`409 auth.admin_needs_second_factor`): một người bật cho mình trước.

Người viết ứng dụng và bộ nối gọi vào các module:

- **`GET /api/v1/files?attached_to=…` trả rỗng với bản ghi của mọi module ở đây** và `GET /files/{id}/usages` chỉ đếm chúng mà không nêu tên; hết từ v0.13.0 (mục trên).
- **Rộng, cao của ảnh công khai** (`width`, `height` cạnh địa chỉ ảnh) có ngay khi tải lên xong, không phải chờ dựng ảnh nhỏ; ảnh cũ chưa có thì một job mỗi giờ của core điền dần. `sizes` vẫn có thể rỗng lúc đầu.
- **`409 files.file_kept`** (xoá file của hàng số đang bán, của giấy tờ) không còn nêu loại bản ghi đang giữ file.
- **Gửi lại với cùng `Idempotency-Key` sau một lỗi có `Retry-After`** luôn chạy thật, không nhận lại lỗi cũ. Với lỗi của các module ở đây (`429`) thì vẫn như trước.
- **`POST /oauth/token`, `/oauth/revoke`** có thể trả `503 temporarily_unavailable` kèm `Retry-After`: giữ token, thử lại sau. Lệnh về tài khoản, vai trò, khoá API có thể trả `409 auth.access_changed`: quyền của người gọi vừa đổi, chưa gì được ghi.

Người viết module ngoài repo này:

- Nơi tự cài trait `Attachments` thêm `open_cleaned`. Job gửi file của bản ghi ra ngoài thì gọi nó, không dựng `Principal` có `files.manage`; lần đầu với một ảnh nó đọc hết ảnh, nên đừng gọi trong transaction ghi.
- Test: `TestApp::contents()` thay `TestApp::modules().contents()`, `TestApp::migrate_up_steps(module, n)` thay `Migrator::up_where`; cả hai ổn định.

### v0.11.0

Không module nào ở đây đổi bảng. Core dựng lại một chỉ mục của bảng giao webhook: giữ nhiều lần giao thì `migrate up` lâu hơn, và lệnh ghi vào bảng đó chờ trong lúc ấy.

Người vận hành:

- **Ảnh công khai được gửi đi không kèm thông tin trong ảnh** (nơi chụp, máy chụp). Ảnh mà máy chủ không bỏ được phần đó (ảnh thô của máy ảnh, Photoshop, file hỏng) thì không công khai được nữa (`409 files.location_not_removable`), và ảnh loại đó đã công khai từ trước thì địa chỉ của nó trả `404`: ảnh sản phẩm, ảnh bài, banner
  dùng nó sẽ trống trên website. Nâng xong thì xem lại các trang chính, thay bằng JPEG, PNG hay WebP. File hàng số (`catalog`) người mua tải về vẫn đúng như file đã tải lên.
- **Lệnh phải có người duyệt khi gọi qua MCP:** gỡ ẩn và xoá bản gốc của lệnh ẩn (`content`, `catalog`), điều chỉnh tồn, khai giá vốn, chốt kiểm kê, giải quyết chênh lệch chuyển kho, gỡ số sê-ri (`inventory`). Ai gọi qua MCP cũng phải chờ, kể cả phiên đăng nhập của người đủ quyền: trước đây người gọi được ngay lệnh gỡ ẩn, còn lệnh tồn kho thì bị từ chối. Tool tự tạo
  yêu cầu (`kernel.approval_pending`); người duyệt bấm ở ứng dụng; gọi lại đúng lệnh đó thì chạy một lần. Không ai duyệt được qua MCP nữa (`kernel.approval_outside_mcp`): cần có người trực màn duyệt. REST không đổi. Khách đang chỉ đọc thì bản này không cho duyệt, phải gỡ ẩn bằng REST; từ v0.12.0 thì duyệt được.
- **Khoá API gắn với một đơn vị** chỉ còn thấy và quản được tài khoản nằm trọn trong đơn vị đó. Phần mềm nào dùng khoá như vậy để tạo tài khoản hay sửa vai trò thì cấp khoá của cả khách.

- **Ảnh gửi cho AI xem (`moderation`)** là bản không kèm thông tin trong ảnh, như ở địa chỉ công khai; ảnh không bỏ được phần đó thì không gửi, chữ của bản ghi vẫn được xem.

Người viết ứng dụng và bộ nối gọi vào các module:

- **Máy chủ bận** trả `503 database_busy` kèm `Retry-After` (trước là `500`): chờ rồi gửi lại.
- **Gửi lại lệnh có `Idempotency-Key`** (đặt đơn, ghi tiền, tạo vận đơn) có thể nhận `409 idempotency_result_unknown`: lần trước đã ghi một phần rồi hỏng. ĐỪNG đổi khoá để gửi lại ngay: đọc lại đơn, phiếu xem lệnh đã có tác dụng chưa.
- **Tham số sai của tool MCP** nay là `invalid_body`, mỗi trường một dòng trong `errors`, không nhắc lại giá trị đã gửi (trước: `validation_failed` trên `arguments`).
- **Tool `lift_restriction`, `lift_restriction_and_publish`, `lift_catalog_restriction`, `post_count`, `settle_transfer`** đòi đúng `version` đã đọc, không nhận `*` (`kernel.approval_version_required`).

Người viết module ngoài repo này:

- Khai trường nội dung: `autoxide_kernel::content` và `Manifest::content(…)`; bỏ feature `unstable` của kernel ở `[dependencies]`.
- Nơi tự cài trait `Files` thêm `open_cleaned` và `cleaned_size`. File gửi ra ngoài hệ thống thì lấy bằng `open_cleaned`, trừ thứ người nhận mua đúng nguyên bản (hàng số).
- Test bỏ `TestApp` mà còn dùng service của nó thì nhận `503 shutting_down`: giữ app sống tới hết bài.

### v0.10.0

Core bỏ hẳn: tách / gộp / dời khách thuê, database riêng cho từng khách, sandbox, khách cha–con, gói bật / tắt module và tính năng, GraphQL, SCIM. Các module ở đây bỏ mọi phần phục vụ chúng. Làm theo thứ tự:

1. **Đang ở bản cũ hơn 0.9.1 thì lên 0.9.1 trước.** Cả các module cũng vậy: chạy bản của repo này ghim `v0.9.1` rồi mới lên bản này.
2. **Khi máy chủ 0.9 còn chạy**, làm nốt thứ bản mới không làm được: lượt dời, tách, gộp dở; khách ở database riêng đưa về database chính; xoá sandbox và rào quyền; sửa gói nào bỏ bớt module hay tính năng. Khách phải bị giữ lại vì chưa trả tiền thì cho tạm nghỉ (`tenant suspend`): sau khi nâng
   mọi khách có đủ mọi module. `autoxide upgrade --dry-run` của bản mới nêu thứ còn sót.
3. **Sau lượt tách / gộp cuối cùng, để máy chủ 0.9 chạy thêm một giờ** với đủ module bật, rồi chờ `events_pending` bằng 0. Phần dọn sau khi tách, gộp của `content`, `catalog`, `engage`… chạy bằng job và event; bản mới không còn chúng. Job loại đó còn chờ lúc nâng thì không ai nhận nữa.
4. **Dừng MỌI máy chủ và worker 0.9.** Không nâng cuốn chiếu được: 0.9 trả 500 trên database đã nâng.
5. `migrate up` (hay `autoxide upgrade`) bằng bản mới, rồi bật máy chủ mới. Bỏ các biến môi trường mà ghi chú của core kể.

Điều khác đi ở các module:

- **Khách chỉ đọc:** job, lịch và event vẫn chạy; chỉ lệnh ghi bị chặn. Bài đã hẹn vẫn lên, việc đã hẹn vẫn làm. Muốn dừng hẳn thì cho khách tạm nghỉ.
- **Địa chỉ, link của khách đã tách hay gộp thôi được dẫn sang khách đang giữ dữ liệu:** link huỷ nhận tin, link xác nhận trong thư gửi từ trước khi tách, địa chỉ nhận tin của hãng vận chuyển. Trước khi nâng, lấy địa chỉ của khách ĐANG giữ dữ liệu (`GET /shipping/carriers`) dán vào trang của hãng; người muốn thôi nhận tin mà link cũ báo lỗi
  thì ghi giúp họ (`POST /engage/newsletter/refusals`).
- **Lịch đăng, gỡ bài theo mục sang lúc tách, gộp** vẫn chạy khi người hẹn còn tài khoản và quyền đăng ở khách này, và quyền lúc hẹn là ở nút gốc hay ở nút nay thuộc khách này; không thì hỏng (`schedules_failed`), người đăng bài được báo: hẹn lại. Nâng xong thì xem lại các lịch gỡ còn chờ.
- **Khách từng tách ra** không còn được báo khi người mua xoá tài khoản ở khách cũ (`DECISIONS.md`, "Vận hành").
- **Kiện hàng còn dính tài khoản của khách khác (`shipping`):** kiện chưa đi, đã nhờ tài khoản đó đặt vận đơn mà chưa biết hãng có nhận không, thì `migrate up` DỪNG và nêu kiện nào. Bật lại bản 0.9, tra từng kiện ở trang của hãng, huỷ ở đó rồi huỷ kiện (`POST /shipping/parcels/{id}/cancel`, `cancelled_at_carrier: true`), xong mới nâng. Kiện đã có mã ở tài khoản kia thì thành vận đơn tự
  đặt, không nhận tin của hãng nữa: người bán tự cập nhật. Kiện còn đi mang `shipping.tracking_code_taken` (kiện đang vướng việc khác thì giữ việc đó): lọc `problem=true` để tìm. Đừng xoá mã của vận đơn có thật rồi đặt lại: thành hai vận đơn. Tiền thu hộ của kiện đã giao mà hãng chưa báo cũng phải ghi tay.
- **Đợt bản tin do khách khác hẹn mà chưa gửi xong (`engage`)** thì dừng với mã `engage.newsletter_tenant_changed`: xem lại người gửi rồi gửi tiếp. Người đang chờ xác nhận theo thông báo quyền riêng tư của khách kia thì phải đăng ký lại.
- **Cài đặt khuyến mại (`promotions`)** mỗi nút còn đúng một dòng: các bản chép từ nút trên được gộp vào, giới hạn và lời khai hàng cấm khuyến mại không mất.
- **Phiếu chuyển kho `handed_over` (`inventory`)** thành `received`.
- **Lần giữ hàng còn mở mà một phần ở kho của khách khác (`inventory`)** thì `migrate up` DỪNG và nêu từng lần giữ. Bật lại bản 0.9: ở khách có đơn thì bấm giao đơn nào thật sự đi lúc này (đơn giữ lại đủ hàng, hay được đánh dấu thiếu) hoặc huỷ đơn; ở khách chỉ còn kho thì nhả lần giữ (`POST /inventory/holds/{id}/release`); lần giữ lập ở quầy (`api`) cũng nhả, rồi giữ lại phần còn cần bằng khoá mới. Xong mới nâng. Khách tạm nghỉ hay chỉ đọc không nhả được: mở lại trước, làm xong rồi cho nghỉ.
- **Lùi về 0.9:** các bảng, cột chỉ phục vụ việc tách / gộp trở lại, nhưng dữ liệu cũ trong đó thì không. Cần dữ liệu cũ thì khôi phục bản sao lưu trước khi nâng.
- **Viết module ngoài repo này:** `api` của các module không còn gì về tách / gộp; bộ nối bỏ các phần `Manifest`, `Later::for_tenant` theo ghi chú của core.

### v0.9.1

- **Trước khi nâng, khách có gói liệt kê module** (`modules` khác `["*"]`): thêm module gửi SMS, đẩy web, đẩy di động vào gói (`PATCH /api/v1/kernel/plans/{plan}`; `modules` thay cả danh sách). Thiếu thì sau khi nâng, xác nhận số điện thoại trả `503 auth.sms_unavailable`, còn thông báo qua kênh đó bị bỏ, sửa gói xong cũng không gửi lại.
- **Bộ nối gọi `NewFile::uploaded_by`:** chỉ nêu người có tài khoản ở khách đó, trong test cũng vậy (`422 files.uploader_unknown`). Không module nào ở repo này nêu người gửi.
- **Giữ chứng cứ và có bộ quét virus:** quét lại một lần ở từng khách (`POST /api/v1/files/scan`), lúc vắng. Gộp khách mà hai bên biết khác nhau về một file thì file đóng chờ quét lại (`409 files.scan_pending`, khoảng một giờ): ảnh của bài, sản phẩm, nhãn vận đơn có thể thiếu trong lúc đó.

### v0.9.0

- **Trước đêm đầu tiên:** `docs/DECISIONS.md`, mục "Vận hành": job dọn dữ liệu của người đã mất tài khoản nay chạy qua mọi module.
- **Địa chỉ nhận tin của hãng vận chuyển phải dán lại** (`GET /shipping/carriers`): đường dẫn giữ nguyên nhưng phần mã cuối khác. Hãng gửi tới địa chỉ cũ nhận `404`.
- **Bộ nối tới hãng, cổng thanh toán** (module ngoài repo này) phải sửa cùng lúc:
  - `orders`: bỏ `plug_payments`, `plug_shipping`, `plug_discounts`; đưa phần của mình bằng `context.contribute::<dyn Payments>`, `context.provide::<dyn ShippingRates>` (khai `provides` trong `manifest`), `context.provide::<dyn Discounts>`. Bộ nối không tự hỏi gói của khách nữa.
  - `shipping`: bỏ `plug_carrier`, `read_webhook`, `CarrierMessage`; đăng ký TRƯỚC `shipping`, `context.contribute::<dyn Carrier>`, khai `webhook()`, và tách việc nhận tin thành `check_message` (chỉ kiểm chữ ký) và `read_message` (chỉ đọc thân).
- Trả lời cho hãng đổi mã: chữ ký sai `401` (trước `403`), địa chỉ lạ `404 inbound.webhook_unknown`, khách chỉ đọc hay tạm nghỉ `403` (trước `503`).

## Kiểm migration hằng ngày

- `server/tests/cli.rs` chạy `migrate up` → `migrate down content` → `migrate up` trên cả hai database: migration của
  module phải lùi được và chạy lại được.
- Trước khi phát hành một bản có migration mới: `scripts/upgrade-check.sh <bản phát hành trước>`.
- Migration có bước dữ liệu: test bằng `TestDatabase::run_upgrade(module, các migration đã có, ghi dữ liệu cũ, kiểm)` —
  nâng, lùi, nâng lại trên dữ liệu theo schema cũ, cả hai database (mẫu: `content/src/search_tests.rs`).
