# Yêu cầu lên core

Khả năng dùng chung mà module cần nhưng không viết trong module (luật ở `CLAUDE.md`, mục "Chia module và ranh giới với
core"). Đủ cả ba điều kiện mới ghi vào đây: (1) không chứa khái niệm của một ngành; (2) từ hai module trở lên sẽ cần,
hoặc rõ ràng chung; (3) hợp hướng core — cắm module dễ, chạy SQLite + Postgres.

Ghi xong thì báo phiên điều phối bằng `send_message` và làm tiếp phần khác. Core làm xong, nâng mốc ghim rồi thì xoá mục
(git giữ lịch sử).

Ứng viên đã thấy, chỉ ghi khi một việc thật sự cần: tìm kiếm toàn văn, đánh số chứng từ theo mẫu, thẻ / phân loại dùng
chung, bình luận. ("Lịch đăng bài" đã xét ở C10: làm trong `content`, xem `DECISIONS.md`.)

## Mẫu

```markdown

### <Tên khả năng>

- **Cần gì:** <hành vi cụ thể, API mong muốn ở mức trait / endpoint>
- **Vì sao chung:** <vì sao không thuộc một ngành; đủ ba điều kiện thế nào>
- **Module dùng:** <module đang cần> (ngay), <module sẽ cần> (sau)
- **Tạm thời trong module:** <làm gì trong lúc chờ, hay hoãn tính năng nào>
- **Ngày ghi / báo điều phối:** <dd/mm/yyyy>
```

## Đang chờ

### Event lỡ trong lúc module bị tắt

- **Cần gì:** module bật lại được biết phần đã lỡ: kernel giao bù event đã ghi trong lúc module tắt (theo thời hạn giữ của
  outbox), hay một lịch job chạy THEO TỪNG KHÁCH (`JobContext::tenant` có giá trị, gọi được trait của module khác) để module tự
  đối chiếu. Hôm nay `Schedule` chỉ chạy theo cả database và chế độ ngủ chỉ nhận `USER_DELETED`.
- **Vì sao chung:** mọi module giữ bản sao trạng thái của module khác qua event đều lệch sau khi tắt / bật; không thuộc ngành
  nào; không phụ thuộc database.
- **Module dùng:** `engage` (ngay: bài bị xoá / chuyển nút); `content` (ảnh bị xoá), `orders`,
  `inventory` (sau).
- **Rà lại với core 0.5.0 (23/12/2026):** vẫn thiếu.
- **Tạm thời trong module:** ghi rõ giới hạn ở `DECISIONS.md`; khách ngừng nhận bình luận bằng công tắc, không tắt module.
- **Ngày ghi / báo điều phối:** 22/12/2026

### Rút lại thư đã xếp hàng, hay hỏi lại bên gửi ngay trước khi gửi

- **Cần gì:** module gửi thư huỷ được thư còn chờ trong hàng đợi của `mail` theo `dedupe_key` (hay theo tiền tố), hoặc `mail` hỏi lại bên gửi
  ngay trước khi gửi (trait đăng ký theo loại thư, trả "còn gửi không"). Kèm cách đọc mức gửi đang áp cho khách (gói, cài đặt, máy chủ).
- **Vì sao chung:** thư chờ lâu (vượt mức, máy chủ thư hỏng) có thể không còn đúng: đã huỷ đăng ký, đơn đã huỷ, lịch đã đổi. Không thuộc ngành
  nào; không phụ thuộc database.
- **Module dùng:** `engage` (ngay: từ chối phải có hiệu lực ngay, NĐ 91/2020); `orders`, `promotions` (sau).
- **Rà lại với core 0.5.0 (23/12/2026):** vẫn thiếu; `Mailer::send_in` mới giải quyết việc xếp thư cùng transaction.
- **Tạm thời trong module:** `engage` trao thư chậm hơn mức mặc định của `mail`, để thư chờ ở bảng của mình.
- **Ngày ghi / báo điều phối:** 22/12/2026

### Yêu cầu duyệt của agent: xoá dữ liệu cá nhân trong đó, và gắn với `If-Match`

- **Cần gì:** (1) `kernel_approval_requests.details` chép nguyên thân request, giữ khoảng 31 ngày; module cần xoá hay che được trường mang dữ liệu
  cá nhân khi yêu cầu đã xong hoặc khi người đó đòi xoá (`write_only` che luôn với người duyệt nên không dùng được). (2) Băm cả `If-Match` và
  hiện cho người duyệt, để lần duyệt chỉ dùng được cho đúng phiên bản đã xem.
- **Vì sao chung:** module nào có lệnh theo email hay số điện thoại, hoặc lệnh không lấy lại được trên một dòng sửa được, đều gặp.
- **Module dùng:** `engage` (ngay); `customers`, `orders` (sau).
- **Rà lại với core 0.5.0 (23/12/2026):** vẫn thiếu.
- **Tạm thời trong module:** agent gửi bản tin phải nêu phiên bản ở địa chỉ; mô tả route dặn agent xoá theo ID.
- **Ngày ghi / báo điều phối:** 22/12/2026

### Đồ thử ổn định: tên miền gắn nút, gói chỉ đọc, giao event

- **Cần gì:** cách ổn định để test của module dựng tên miền gắn nút, vd `TestAppBuilder::domain_on(slug, tên miền, org)`, hay đưa trait `OrgNodes` ra khỏi
  `unstable`; cách đặt gói dịch vụ của khách ở mức chỉ đọc (hôm nay phải cài `unstable::entitlement::Entitlements`). Kèm theo: `TestApp::modules` (giao event tay, liệt kê sổ `PersonalData` / `SubjectData`) thành ổn định, để module kiểm được là mình đã
  đăng ký sổ dữ liệu cá nhân cả lúc bị tắt.
- **Vì sao chung:** `RequestDomain::org`, `allowed_while_read_only` đã ổn định nhưng module nào dùng cũng phải thử; nghĩa vụ xuất / xoá dữ liệu cá nhân có ở mọi module giữ dữ
  liệu người; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `content`, `menus`, `engage` (ngay); `catalog`, `customers`, `orders` (sau).
- **Tạm thời trong module:** test cài hai trait `unstable` đó; `engage` bật feature `unstable` của `autoxide-testkit`, chỉ ở
  `[dev-dependencies]`.
- **Ngày ghi / báo điều phối:** 22/12/2026

### Gắn file đang công khai vào bản ghi mà không cần quyền xem file

- **Cần gì:** `Attachments::attach` nhận cả file ĐANG CÔNG KHAI của khách (ai cũng tải được rồi, gắn không lộ thêm gì), hay một hàm riêng cho
  việc đó. Nay nó đòi người gọi là người tải lên hoặc có `files.manage`: người dịch, người đăng bài dùng ảnh công khai của người khác không
  gắn được, nên khi tài khoản người tải lên bị xoá thì ảnh của bài đang đăng mất hẳn. Từ core 0.5.0 còn hai hệ quả: ảnh không gắn thì không đóng được khi
  bài bị ẩn hay hồ sơ bị xoá (`RecordFiles` chỉ chạm file đã gắn), và ở lại khách cũ khi tách khách. Ngược lại, bài đang hiện ảnh mà chưa gắn được thì mất ảnh khi một
  bản ghi khác có gắn nó bị ẩn hay xoá, vì core không biết bài kia còn dùng.
- **Vì sao chung:** mọi module hiện ảnh công khai (bài viết, menu, sản phẩm) đều cần; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `content` (ngay: ảnh thân bài, ảnh tác giả), `menus` (ngay: ô nổi bật), `catalog` (sau).
- **Rà lại với core 0.5.0 (23/12/2026):** vẫn thiếu.
- **Tạm thời trong module:** gắn cố hết sức ở mỗi lần ghi / đăng (`modules/content/src/held_files.rs`, `modules/menus/src/pictures.rs`); lệnh ẩn và lệnh xoá
  tác giả nêu ảnh không đóng được.
- **Ngày ghi / báo điều phối:** 22/12/2026

### Kiểm cài đặt theo khách với dữ liệu của khách

- **Cần gì:** `TenantSetting` nhận một bộ kiểm bất đồng bộ của module, thấy `TenantContext` và giá trị SẮP lưu (nên đọc được cài đặt khác của
  khách và dữ liệu của module), trả lỗi thì `PUT /kernel/settings/{name}` báo 422 / 409 của module. Nay `checked(fn(&str))` chỉ thấy một giá trị.
  Kèm theo, có ích riêng: event `kernel.setting_changed` mang giá trị cũ và mới của cài đặt không bí mật.
- **Vì sao chung:** cài đặt nào phụ thuộc cài đặt khác (ngôn ngữ mặc định trong danh sách ngôn ngữ, ba tiền tố khác nhau) hay phụ thuộc dữ liệu đều gặp; không
  thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `content` (ngay: tiền tố địa chỉ, ngôn ngữ, `content.sites`), `menus` (ngay: ngôn ngữ), `catalog` (ngay: tiền tố không đụng trang của `content`), `engage` (sau).
- **Tạm thời trong module:** `content` bỏ qua bộ giá trị sai lúc chạy, báo ở `GET /content/addresses`, và có `POST /content/addresses/check` để giao diện
  thử trước khi lưu; nhớ các tiền tố đã dùng trong bảng riêng vì event không nói giá trị cũ. `catalog` như vậy, và mỗi lần đọc phải hỏi `content` có trang nào ở tiền tố không, vì cài đặt lưu thẳng không ai chặn.
- **Ngày ghi / báo điều phối:** 23/12/2026

### Link trong thư cũ: bỏ lượt tách xong trước khi dữ liệu tới

- **Cần gì:** `TenantDirectory::link_tenants` đi theo chuỗi khách có xét thứ tự các lượt: từ một khách, bỏ các nhánh đã tách đi trước khi dữ liệu của link
  tới khách đó. Nay B gộp vào A sau khi A đã tách C thì link của B vẫn hỏi cả C.
- **Vì sao chung:** mọi module dùng link sống lâu trong thư đều đi qua hàm này; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `engage` (ngay: "từ chối mọi bản tin" ghi thừa một lời từ chối ở C, chỉ cho email của chính người bấm); `orders` (sau).
- **Tạm thời trong module:** chấp nhận, không làm đường vòng.
- **Ngày ghi / báo điều phối:** 23/12/2026 (core nhận, làm sau 0.5.0)

### Nhập hàng loạt thành hạng ổn định, lỗi dòng theo ngôn ngữ người xem, và khung XUẤT chạy nền

- **Cần gì:** (1) `autoxide_kernel::unstable::imports` thành ổn định; (2) `GET /kernel/imports/{id}/errors` (cả bản CSV) trả câu lỗi theo
  `Accept-Language`: giữ khuôn câu và tham số của từng lỗi trường / mã lỗi thay vì câu tiếng Anh đã điền; (3) khung xuất đối xứng với khung
  nhập: module khai cột và hàm đọc theo trang trong phạm vi của người xuất, core lo job, kiểm lại quyền, giữ file, tải về, hạn xoá, ô CSV chặn
  công thức (và gỡ dấu chặn khi nhập lại).
- **Vì sao chung:** đưa dữ liệu ra / vào bằng bảng tính là việc của mọi module có danh sách; không thuộc ngành nào; SQLite + Postgres như khung nhập.
- **Module dùng:** `catalog` (ngay); `content`, `engage`, `moderation` (đang tự đọc file trong request, `modules_common::csv`, vì không bật `unstable`); `customers`, `inventory`, `orders` (sau).
- **Tạm thời trong module:** `catalog` dùng khung nhập thử nghiệm; tự giữ file xuất (hai bảng, hai job) và tự chặn / gỡ công thức
  (`modules/catalog/src/transfers/`). Lỗi dòng nhập chỉ có tiếng Anh, giao diện dịch theo `code`. File nhập qua khung của core không gỡ được
  dấu `'` chống công thức, nên module gỡ.
- **Ngày ghi / báo điều phối:** 23/12/2026

### Lịch chạy theo từng khách

- **Cần gì:** `Schedule` xếp một job cho MỖI khách đang hoạt động (`JobContext::tenant` có giá trị), chọn được giờ trong ngày và múi giờ (vd 0 giờ `Asia/Ho_Chi_Minh`), chạy bù khi máy chủ nghỉ qua giờ đó. Nếu chưa
  làm được thì đưa `TenantDirectory::open_other_tenant` lên hạng ổn định cho job quét đã khai `CrossTenant`.
- **Vì sao chung:** đóng sổ ngày, hàng hết hạn, nhắc công nợ, dọn dữ liệu theo cài đặt của khách đều là "mỗi khách, mỗi ngày một lần"; không thuộc ngành nào; không phụ thuộc database. Cũng giải quyết yêu cầu "Event lỡ trong lúc
  module bị tắt" ở trên.
- **Module dùng:** `catalog` (ngay: kiểm hàng đang bán đầu ngày); `inventory`, `orders`, `finance` (sau).
- **Tạm thời trong module:** lịch mỗi giờ trên cả database, quét khách nào có hàng đang bán rồi mở từng khách bằng `open_other_tenant` (thử nghiệm) để xếp job có khoá duy nhất theo ngày (`modules/catalog/src/readiness/job.rs`).
- **Ngày ghi / báo điều phối:** 23/12/2026

### Biết lệnh đi qua tool MCP, kể cả tool của core

- **Cần gì:** `Principal` (và bản chụp của nó trong job nhập) cho biết lệnh tới qua MCP, vd `principal.via_mcp()`, hay core đổi loại bên gọi thành `Agent` cho mọi lệnh ghi đi qua tool. Hôm nay module tự đổi trong tool của mình, còn
  `kernel.create_import` gọi bằng phiên đăng nhập của một người thì importer thấy đúng người đó.
- **Vì sao chung:** luật AI, lời khai chịu trách nhiệm, duyệt của người: module nào phân biệt người với agent cũng cần; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (ngay: nhãn AI, điều kiện bán), `content` (ngay: nhãn AI), `orders`, `finance` (sau).
- **Tạm thời trong module:** tool ghi của module gọi `ai_label::via_tool`; đường nhập file qua MCP còn hở, ghi ở `DECISIONS.md`.

### Tìm toàn văn trong danh sách của module thành hạng ổn định, dùng được như một điều kiện

- **Cần gì:** (1) `autoxide_kernel::unstable::search` (`word_key`, `TextSearch`, `create_text_index`, `drop_text_index`) thành ổn định; (2) `TextSearch` cho lấy ĐIỀU KIỆN khớp
  (`matches(q) -> Cond<R>`), để ghép vào danh sách sắp theo cột khác và vào câu đếm mà vẫn dùng chỉ mục trên SQLite; (3) bước dữ liệu của migration (`MigrationDb`) thêm dòng được bằng
  record, như `update_by_key` đang sửa được.
- **Vì sao chung:** danh sách nào vừa tìm vừa cho chọn cách sắp cũng cần; không thuộc ngành nào; core đã có phần chạy trên cả hai database.
- **Module dùng:** `catalog` (ngay); `customers`, `orders`, `content` (sau).
- **Tạm thời trong module:** `catalog` dùng bản thử nghiệm (`modules/catalog/src/search.rs`, `migration/m0019_sort_and_search.rs`); sắp theo giá hay ngày thì tự ghép `LIKE '% từ%'` cùng luật (`search::matching`), nên
  trên SQLite câu đó quét chữ của cửa hàng; bước dữ liệu thêm dòng bằng SQL viết tay.
- **Ngày ghi / báo điều phối:** 23/12/2026

### Nguồn tìm kiếm chung thành hạng ổn định

- **Cần gì:** `autoxide_kernel::unstable::find` (`FinderSource`, `Found`, `SearchQuery` và kiểu đi kèm) thành ổn định, để module khai thứ tìm được ở `GET /kernel/find` mà không bật feature `unstable`.
- **Vì sao chung:** một ô tìm cho cả hệ thống là một trong sáu thứ mọi module phải phủ; không thuộc ngành nào; core đã có phần chạy trên cả hai database.
- **Module dùng:** `content` (bài, trang, chuyên mục), `menus` (menu), `engage` (form, danh sách bản tin, đợt gửi), `catalog` (hàng hoá): ngay khi có; mọi module sau.
- **Tạm thời trong module:** chưa khai; mỗi module có ô tìm riêng trong danh sách của nó.
- **Ngày ghi / báo điều phối:** 24/12/2026

### Giữ một file làm chứng cứ dù người dùng đã xoá

- **Cần gì:** `Files` cho module giữ một file tới một ngày hay tới khi module bỏ giữ, theo (loại bản ghi, id): file bị người dùng xoá thì biến khỏi mọi danh sách và địa chỉ công khai nhưng nội dung còn, chỉ module
  đang giữ đọc được qua quyền của nó. Không đổi việc file đang công khai hay không, không mở lại file nào.
- **Vì sao chung:** hồ sơ xử lý vi phạm, bản đã công bố, chứng từ kèm ảnh chụp: module nào phải giữ bằng chứng theo hạn cũng cần; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog`, `content` (ngay: sổ lệnh ẩn, bản đã đăng); `orders`, `finance` (sau).
- **Tạm thời trong module:** chỉ giữ ID file; người xử lý tự tải ảnh về khi cần làm chứng cứ.
- **Ngày ghi / báo điều phối:** 23/12/2026

### Gửi file dạng luồng ở hạng ổn định

- **Cần gì:** `autoxide_kernel::unstable::http::StreamedDownload` (và `IsHead`) thành ổn định, kèm cách ổn định đọc `Range` để tải tiếp; hoặc `Attachments` cấp được địa chỉ tải ngắn hạn, dùng một lần, cho một file gắn vào bản ghi của module.
- **Vì sao chung:** `Attachments::open` trả luồng byte ổn định nhưng không có cách ổn định nào gửi nó ra; `Download` giữ cả file trong bộ nhớ. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (ngay: file bán), `orders` (sau: người mua tải), mọi module có tệp đính kèm lớn. `engage` (ngay: xuất người đăng ký bản tin; tạm để trần 8 MiB mỗi file), `content` (xuất bài viết).
- **Tạm thời trong module:** `catalog` dùng bản thử nghiệm ở một chỗ (`modules/catalog/src/digital/http.rs`).
- **Ngày ghi / báo điều phối:** 23/12/2026

### Không cho xoá file mà bản ghi của module đang cần

- **Cần gì:** module đánh dấu được liên kết là "phải giữ" (vd `Attachments::attach_kept`): `DELETE /files/{id}` và xoá hẳn trả 409 nêu loại bản ghi đang giữ, kể cả với người tải lên và `files.manage`; gỡ dấu thì xoá được như thường.
- **Vì sao chung:** file bán cho người đã trả tiền, chứng từ kế toán, giấy tờ phải lưu theo luật: người tải lên xoá là mất cả. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (ngay: file bán, giấy tờ), `orders`, `finance` (sau).
- **Tạm thời trong module:** báo 404 `catalog.digital_file_unavailable` và ghi log lỗi; khôi phục từ thùng rác của `files` là tải lại được.
- **Ngày ghi / báo điều phối:** 23/12/2026

### Cột ngày đọc lại được mọi ngày đã ghi

- **Cần gì:** trên PostgreSQL, `Date` ghi 31/12/9999 thì được, đọc lại thì lỗi (đọc `date` đi qua mốc thời gian, mà mốc cuối của thư viện dừng trước ngày
  đó). Đọc bằng phép cộng ngày, hay từ chối ngay lúc ghi. SQLite không bị.
- **Vì sao chung:** một dòng như vậy làm hỏng mọi câu đọc bảng của nó, kể cả câu xoá qua API; ngày "không hạn" gõ 31/12/9999 là thói quen phổ biến.
- **Module dùng:** `catalog` (ngay), mọi module có cột ngày (sau).
- **Tạm thời trong module:** `catalog` chỉ nhận ngày từ năm 1900 tới 2200 (`rules/applied.rs`, `check_day`).
- **Ngày ghi / báo điều phối:** 23/12/2026

### Gửi thông báo thành hạng ổn định

- **Cần gì:** `autoxide_notifications::api` (`Notifier`, `NotificationKind`, `NotificationTemplate`, `Notification`, `Recipient`, `HolderGroup`, `Category`,
  `Channel`, và `api::testing::FakeNotifier`) vào `xtask/stable-surface.txt`, như `autoxide_files::api`; hoặc dời hợp đồng gửi vào kernel như `Mailer`.
- **Vì sao chung:** "báo đúng người có quyền" là một trong sáu thứ mọi module phải phủ; hợp đồng này là đường duy nhất để làm mà không tự viết. Không thuộc
  ngành nào; không phụ thuộc database.
- **Module dùng:** `moderation`, `catalog`, `content`, `engage` (đang dùng); rồi mọi module.
- **Tạm thời trong module:** `moderation` dùng thẳng `autoxide_notifications::api`, gọi ở một file (`modules/moderation/src/notice.rs`), ghim cùng tag với core. Crate
  đó bật feature `unstable` của kernel nên bản dựng nào có nó cũng bật theo; luật `unstable-feature` vẫn giữ mã của module không dùng.
- **Ngày ghi / báo điều phối:** 24/12/2026

### Một thông báo cho mỗi người khi việc xảy ra ở nhiều nút

- **Cần gì:** `Notifier` nhận một lần gửi gồm nhiều nút, mỗi nút kèm số liệu riêng, rồi gửi mỗi người MỘT tin tính trên đúng những nút người đó với tới (vd `Recipient::HoldersPerUnit { permission, units: Vec<(nút, số)> }`, tham số cộng theo người). Hoặc đưa
  `PermissionHolders` ra khỏi `unstable` để module tự gộp. Kèm theo: `notifications` khai `Manifest::provides::<dyn Notifier>()` để dùng được `optional`, và `autoxide_notifications::api` vào phần Rust ổn định như `files`.
- **Vì sao chung:** cảnh báo tồn kho, đơn chờ xử lý, công nợ quá hạn đều xảy ra ở nhiều chi nhánh cùng lúc, và trụ sở chỉ muốn một tin; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog`, `moderation`, `content`, `engage` (ngay); `inventory`, `orders`, `finance` (sau). Phải tính cả người được giao quyền độ sâu cả khách ở một nhánh khác: `not_inherited` ở từng nút bỏ sót họ.
- **Tạm thời trong module:** gửi `Recipient::Holders` cho từng nút: đúng người, nhưng người ở nút trên nhận một tin mỗi nút. Tối đa 10 tin mỗi giờ mỗi khách, phần sau chờ giờ kế, để không chạm giới hạn 20 tin mỗi giờ (`modules/catalog/src/readiness/notice.rs`).
- **Core đã làm** trên `develop` (24/12/2026, chưa phát hành): `Recipient::HoldersAcross(HolderUnits)` và `Manifest::provides`. Khi ghim bản core có nó thì `catalog` chuyển sang và bỏ mức 10 tin mỗi giờ. `autoxide_notifications::api` vẫn ngoài phần ổn định.
- **Ngày ghi / báo điều phối:** 24/12/2026

## Theo dõi

Chưa đủ điều kiện, ghi lại để khi có module thứ hai thì xét lại.

### Thẻ / phân loại dùng chung

- **Cần gì:** phân loại có cây (chuyên mục) và phẳng (thẻ), tên / slug theo ngôn ngữ, gắn vào bản ghi của module bất kỳ
  qua ID, chặn vòng và giới hạn độ sâu.
- **Vì sao chung:** không chứa khái niệm ngành; `catalog` (danh mục sản phẩm, nhãn) sau này có thể cần đúng cơ chế này.
  Chưa đủ điều kiện (2): hiện chỉ `content` cần.
- **Module dùng:** `content` (ngay, trong `terms.rs`), `catalog` (có thể, sau).
- **Tạm thời trong module:** `content` tự giữ bảng `content_term*`; khi `catalog` bắt đầu thì xét có đưa lên core hay chép.
- **Ngày ghi / báo điều phối:** 21/12/2026
