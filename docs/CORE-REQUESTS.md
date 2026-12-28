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

### Đồ thử ổn định: xuất và xoá dữ liệu của một người, tạo người phải xác nhận lại đăng nhập

- **Cần gì:** (1) `TestApp` xuất / xoá dữ liệu cá nhân qua đúng các sổ mà core hỏi (`PersonalData`, `SubjectData`): nay phải đi qua `TestApp::modules` (`unstable`), còn
  `personal_data_modules` / `subject_data_modules` chỉ nói tên module; (2) tạo `Principal` đăng nhập đã lâu ở khách có đánh dấu permission nhạy cảm (nay
  là `unstable::access::StepUp`); (3) lùi rồi nâng lại vài migration trên database đang có dữ liệu (nay là `unstable::migration::Migrator`).
- **Vì sao chung:** module nào giữ dữ liệu người, có lệnh nhạy cảm hay có bước dữ liệu trong migration đều phải thử; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** mọi module đang có (ngay); mọi module sau.
- **Tạm thời trong module:** chỉ test dùng, trong khối `#[cfg(test)] mod … {}`; feature `unstable` của `autoxide-testkit` chỉ ở `[dev-dependencies]`.
- **Ngày ghi / báo điều phối:** 24/12/2026

### Điều kiện khớp chữ dùng chỉ mục được trong câu con

- **Cần gì:** `TextSearch::matches` (core 0.6.0) dùng chỉ mục trên SQLite khi đứng thẳng trong câu đọc bảng có chữ. Khi bảng có chữ nằm trong câu con
  (`EXISTS`: bản dịch của một sản phẩm, một bài) thì SQLite vẫn đọc từng dòng chữ. Cần một dạng cho câu con, vd danh sách khoá của dòng khớp.
- **Vì sao chung:** bản ghi nhiều ngôn ngữ nào cũng để chữ ở bảng con; không thuộc ngành nào; PostgreSQL không bị.
- **Module dùng:** `catalog` (ngay); `content` (sau).
- **Tạm thời trong module:** sắp theo giá hay ngày thì `catalog` ghép `LIKE '% từ%'` cùng luật (`search::matching`).
- **Ngày ghi / báo điều phối:** 24/12/2026

### Nhóm dòng phải ghi cùng nhau trong khung nhập

- **Cần gì:** `ImportHandler` khai khoá nhóm của một dòng (vd `fn group(&self, row: &Self::Row) -> Option<String>`); các dòng cùng nhóm luôn ở cùng một lượt ghi, một dòng trong nhóm bị từ chối thì cả nhóm không ghi, và chạy thử đưa cả nhóm.
- **Vì sao chung:** file nào có nhiều dòng tả MỘT việc cũng cần (các lô của một mặt hàng, các vế của một bút toán); không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `inventory` (ngay: kiểm kê nhiều lô của một mặt hàng); `finance` (sau: bút toán nhiều dòng).
- **Tạm thời trong module:** xét theo lượt 200 dòng của core; dòng bị từ chối thì nhập lại với cột `take_held`.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Hỏi một lần nhiều đơn vị có đang khoá không

- **Cần gì:** `OrgTree::ensure_writable_unlocked` cho nhiều nút trong một câu truy vấn, vd `OrgTree::writable_of(db, tenant, &[OrgId]) -> HashSet<OrgId>` (nút có mọi nút trên đều đang mở).
- **Vì sao chung:** module nào gom dữ liệu của nhiều đơn vị cho một câu trả lời cũng phải bỏ đơn vị đang khoá; không thuộc ngành nào; `OrgTree::ancestors_of` đã làm vậy cho nút trên.
- **Module dùng:** `inventory` (ngay: kho nào bán được); `orders` (sau).
- **Tạm thời trong module:** hỏi từng nút có kho (`warehouses.rs`, `usable`): số câu theo số đơn vị có kho phục vụ, không theo số hàng.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Khai trường nội dung ở hạng ổn định

- **Cần gì:** đưa `unstable::content` (`ContentKind`, `ContentField`, `ContentSource`, `ContentRecord`, `ContentText`, `Want`, `ContentChecker`, `Verdict`…, và `Contents` cho bộ quét), `Manifest::unstable(…).content`, cùng `TestApp::undeclared_content`,
  `unloaded_content` ra hạng ổn định.
- **Vì sao chung:** luật "sáu thứ" bắt mọi module khai, nên mọi module phải bật feature `unstable` cho mã chạy thật; khi đó trình biên dịch không còn chặn thứ thử nghiệm nào khác. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** cả chín module (ngay); mọi module sau.
- **Tạm thời trong module:** dùng bản thử nghiệm, chỉ phần này (`DECISIONS.md`, mục Cách làm).
- **Ngày ghi / báo điều phối:** 26/12/2026

### Đọc phần góp của module khởi động sau, trong phần ổn định

- **Cần gì:** `StartContext::later_contributions` (hay một cách tương đương) vào `xtask/stable-surface.txt`: module nền đọc phần góp của module đứng sau nó.
- **Vì sao chung:** module nền nào có chỗ cắm cho module sau cũng cần; không có khái niệm ngành; không đụng database.
- **Module dùng:** `orders` (ngay: cổng thanh toán, phí giao, giảm giá); `promotions` (ngay: cắm vào `orders`); `shipping` (ngay: hãng vận chuyển); `finance` (sau).
- **Tạm thời trong module:** `orders::api::Orders` có ba hàm `plug_…` để module sau gọi trong `start` của nó, giữ trong `plugs.rs`.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Cài đặt danh sách header mà trình duyệt được gửi từ tên miền khác

- **Cần gì:** module khai được header riêng của nó cho CORS (nay danh sách cố định trong core).
- **Vì sao chung:** khoá phiên của khách chưa đăng nhập (giỏ hàng, bản nháp form, khảo sát) hợp lẽ nhất là một header; không thuộc ngành nào.
- **Module dùng:** `orders` (ngay: khoá giỏ); `promotions` (sau).
- **Tạm thời trong module:** khoá giỏ và mã mở đơn đi trong thân request, nên các lệnh ĐỌC giỏ, đọc đơn của khách vãng lai là `POST`.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Hỏi gói của khách có module nào không, trong phần ổn định

- **Cần gì:** một cách ổn định để module hỏi "khách này đang dùng được module tôi không" (nay chỉ có `unstable::entitlement::EntitlementsHandle::module_enabled`), hoặc core tự chặn phần đóng góp, phần cắm của module mà gói không có.
- **Vì sao chung:** core chặn route, tool, event, job của module không có trong gói, nhưng không chặn được lời gọi qua trait từ module khác. Module nào cắm vào module khác cũng gặp; không có khái niệm ngành; không chạm database.
- **Module dùng:** `promotions` (ngay: cắm giảm giá vào `orders`); `shipping` (ngay: cắm phí giao vào `orders`); `orders` và `customers` (ngay: `orders` gọi phần điểm của `customers`, và cắm phần trả lời về đơn vào đó); `finance` (sau).
- **Tạm thời trong module:** hàm `serves` ở `promotions/src/service.rs` và `shipping/src/service.rs`, mỗi module dùng API thử nghiệm ở đúng một chỗ.
- **Ngày ghi / báo điều phối:** 27/12/2026

### Nhận webhook của nhà cung cấp ngoài, trong phần ổn định

- **Cần gì:** đưa khung nhận tin của `unstable::provider` (địa chỉ theo khách, thân thô, kiểm chữ ký, theo khách qua lượt tách / gộp) ra hạng ổn định, kèm chỗ để bên nhận tự chọn thân trả lời.
- **Vì sao chung:** hãng vận chuyển, cổng thanh toán, hoá đơn điện tử, mạng xã hội đều gửi tin tới theo cùng cách; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `shipping` (ngay); module cổng thanh toán, `finance` (sau).
- **Tạm thời trong module:** `webhooks.rs` dựng địa chỉ bằng `link_token` + mã dẫn xuất từ `SecretKey`, tìm khách bằng `TenantDirectory::link_tenants`; bộ nối kiểm chữ ký.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Module tự tạo file trong `files`

- **Cần gì:** một hàm ở `autoxide_files::api::Files` để module lưu byte nó có sẵn thành file (tên, loại, nút, hạn tự xoá), không qua lượt tải lên của người dùng.
- **Vì sao chung:** nhãn vận chuyển, hoá đơn PDF, ảnh do máy tạo; không thuộc ngành nào.
- **Module dùng:** `shipping` (nhãn), `finance` (hoá đơn, sau).
- **Tạm thời trong module:** xin nhãn ở hãng mỗi lần bấm và trả thẳng về, không lưu.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Ảnh nào đang công khai, theo bản mới nhất

- **Cần gì:** `autoxide_files::api::Files` có thêm một hàm như `public_files` mà đọc database chính (hay `FileInfo` nói file có đang công khai), cho chỗ mà câu trả lời dẫn tới một quyết định hay một lần gửi ra ngoài.
- **Vì sao chung:** "file này còn công khai không" không thuộc ngành nào; module nào gửi, chép hay ghi dựa trên nó đều cần câu trả lời không trễ; không phụ thuộc database.
- **Module dùng:** `moderation` (ngay: ảnh gửi cho AI chỉ được là ảnh đang công khai); `catalog`, `content` (kiểm file trước khi ghi).
- **Tạm thời trong module:** `moderation` hỏi `public_files` ngay trước lúc gửi, nên ảnh vừa thôi công khai trong khoảng trễ của bản sao vẫn có thể đi.
- **Ngày ghi / báo điều phối:** 26/12/2026

### Câu lỗi của tool MCP chỉ nêu tên trường

- **Cần gì:** khi thân lệnh của một tool không đọc được (sai kiểu), câu lỗi nêu trường và kiểu cần có, như lỗi của REST theo từng trường, chứ không chép giá trị đã gửi.
- **Vì sao chung:** module nào nhận dữ liệu cá nhân hay khoá qua tool cũng cần: câu lỗi đi vào hội thoại và nhật ký của ứng dụng gọi.
- **Module dùng:** `customers` (ngày sinh, số giấy tờ lúc tham gia), `orders`, `shipping` (tên, điện thoại người nhận).
- **Tạm thời trong module:** không có; giá trị chỉ quay về đúng bên đã gửi nó.
- **Ngày ghi / báo điều phối:** 28/12/2026

### Bước chờ duyệt tính cả lệnh tới qua MCP

- **Cần gì:** một cách khai cho tool / endpoint đã có `requires_approval_for_agent` rằng mọi lệnh qua MCP (`Principal::via_mcp`) cũng phải chờ duyệt, dù bên gọi là phiên của người, tài khoản dịch vụ hay app; và để người gọi
  qua MCP tạo được yêu cầu duyệt ngay từ tool, không phải đi vòng qua REST.
- **Vì sao chung:** `modules_common::caller` đã coi lệnh qua MCP là của agent; module nào có lệnh cần người chốt cũng gặp; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `inventory` (ngay: điều chỉnh, chốt kiểm kê, chênh lệch chuyển kho, giá vốn, gỡ số sê-ri, trả khoá của lần giữ); `content`, `catalog` (ngay: gỡ ẩn, xoá chứng cứ).
- **Tạm thời trong module:** `inventory` từ chối mọi lệnh qua MCP ở cả chỗ có và chỗ không có bước duyệt, agent đi qua REST; `content`, `catalog` theo core ở chỗ có bước duyệt. Hướng dẫn vận hành: khoá của agent phải là loại agent.
- **Ngày ghi / báo điều phối:** 27/12/2026

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

- **Khung xuất** (`Manifest::exporters`): `catalog`, `content`, `inventory`, `moderation` đã dùng. `engage` không dùng vì file là dữ liệu cá nhân (`DECISIONS.md`).
- **Kết luận của bộ quét** (`Contents::conclude`, `ContentSource::concluded`): chưa module nào làm gì với kết luận (`DECISIONS.md`, mục Module `moderation`).
- **Giữ file làm chứng cứ** (`RecordFiles::hold_evidence…`): giữ thêm bản sao của file mà chưa có chỗ xem lại nó và chưa có hạn huỷ thì chỉ là giữ thêm dữ liệu, có khi là dữ liệu cá nhân.
  Dùng khi sổ lệnh ẩn và bản đã đăng có endpoint đọc file được giữ và ngày hết hạn. Tới lúc đó sổ chỉ giữ ID file.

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

### Hỏi một tài khoản có còn ở khách thuê này không

- **Cần gì:** trait ổn định trong kernel, vd `access::Accounts::known(tenant, &[UserId]) -> HashSet<UserId>`: tài khoản nào còn là người dùng của khách thuê này. `autoxide_auth::api::Users::find` trả lời được nhưng crate đó không thuộc phần ổn định; `access::AccountVerification` trả
  `None` cho cả "chưa có số điện thoại" lẫn "không có tài khoản" nên không phân biệt được.
- **Vì sao chung:** module nào giữ ID tài khoản cũng gặp sau khi tách khách thuê: dòng dữ liệu đi, tài khoản ở lại. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `customers` (ngay: cho gộp hai hồ sơ khi tài khoản cũ đã ở lại khách kia; xoá theo email tới được hồ sơ của tài khoản không còn ở đây); `content` (sau: tác giả gắn tài khoản).
- **Tạm thời trong module:** nhân viên tự kiểm rồi gỡ tài khoản khỏi hồ sơ (`DELETE /customers/{id}/account`), quyền riêng.
- **Ngày ghi / báo điều phối:** 28/12/2026
