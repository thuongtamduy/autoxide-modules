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

Không có mục nào.

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

- **Khai loại bản ghi** (`StartContext::resource_type`, `autoxide_kernel::resource`, ổn định từ core 0.13.0): `catalog`, `content`, `menus`, `shipping` gắn file vào bản ghi mà chưa khai, nên
  `GET /files?attached_to=…` trả rỗng và `GET /files/{id}/usages` không nêu tên bản ghi của chúng. Khai là một việc riêng: mỗi loại phải quyết ai được biết tới bản ghi.
- **Khung xuất** (`Manifest::exporters`): `catalog`, `content`, `inventory`, `moderation` đã dùng. `engage` không dùng vì file là dữ liệu cá nhân (`DECISIONS.md`).
- **Nhóm dòng ghi cùng nhau** (`Importer::grouped_by`, `ImportHandler::check_group`): `inventory` chưa dùng cho kiểm kê nhiều lô của một mặt hàng; nay vẫn xét theo lượt 200 dòng, dòng bị từ chối thì nhập lại với cột `take_held`.
- **Hỏi một lần nhiều nút có đang khoá không** (`OrgTree::frozen_among`): `inventory` (`warehouses.rs`, `usable`) còn hỏi từng nút có kho.
- **Header riêng cho CORS** (`Manifest::cors_request_headers`): `orders` vẫn nhận khoá giỏ và khoá mở đơn trong thân request. Đổi sang header là đổi hợp đồng với website đang viết, và thân request thì không vào log của máy chủ trung gian.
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
