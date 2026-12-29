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

- **Cần gì:** (1) `TestApp` xuất / xoá dữ liệu cá nhân qua đúng các sổ mà core hỏi (`PersonalData`, `SubjectData`): nay phải đi qua `TestApp::modules` (`unstable`); phần ổn định mới có
  `personal_data_modules`, `subject_data_modules`, `people_with_data`; (2) tạo `Principal` đăng nhập đã lâu ở khách có đánh dấu permission nhạy cảm (nay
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

### Khai trường nội dung ở hạng ổn định

- **Cần gì:** đưa `unstable::content` (`ContentKind`, `ContentField`, `ContentSource`, `ContentRecord`, `ContentText`, `Want`, `ContentChecker`, `Verdict`…, và `Contents` cho bộ quét), `Manifest::unstable(…).content`, cùng `TestApp::undeclared_content`,
  `unloaded_content` ra hạng ổn định.
- **Vì sao chung:** luật "sáu thứ" bắt mọi module khai, nên mọi module phải bật feature `unstable` cho mã chạy thật; khi đó trình biên dịch không còn chặn thứ thử nghiệm nào khác. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** cả mười module (ngay); mọi module sau.
- **Tạm thời trong module:** dùng bản thử nghiệm, chỉ phần này (`DECISIONS.md`, mục Cách làm).
- **Ngày ghi / báo điều phối:** 26/12/2026

### Xoá hẳn một khách không phải là mọi người ở đó xoá tài khoản

- **Cần gì:** `privacy.forget_gone` phân biệt "người đó xoá tài khoản" với "khách nắm tài khoản bị xoá hẳn". Khách đã tách ra còn giữ dữ liệu của những tài khoản chỉ có ở khách cũ thì: chặn hay cảnh báo lúc xoá khách cũ (nêu số người), hoặc chép tài khoản sang trước, hoặc coi họ là người không còn tài khoản mà không dọn.
- **Vì sao chung:** module nào khai `PersonalData::people` cũng gặp; tách khách là việc của core. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `customers`, `orders`, `engage`, `promotions` (ngay).
- **Tạm thời trong module:** dặn người vận hành cho khách cũ tạm nghỉ, đừng xoá (`DECISIONS.md`, "Vận hành").
- **Ngày ghi / báo điều phối:** 27/12/2026

### Bỏ app thì core bỏ các phần module đã góp

- **Cần gì:** lúc các module dừng (app của test bị bỏ, máy chủ tắt), core bỏ các `SettingGuard`, và mọi phần góp khác nó đang giữ, như đã làm với danh sách bên xử lý dữ liệu; hoặc `TestApp` báo khi bỏ app mà module còn sống.
- **Vì sao chung:** module nào cũng giữ `TenantSettings`, mà `TenantSettings` giữ guard của module: guard chỉ cần giữ lại module, trực tiếp hay qua module khác, là thành vòng, không gì báo. Không thuộc ngành nào.
- **Module dùng:** `catalog`, `content` (ngay: đã gỡ hai vòng như vậy bằng `Weak`); mọi module sau có guard.
- **Tạm thời trong module:** giữ `Weak` trong guard; `server/tests/released.rs` canh cả server.
- **Số đo** (27/12/2026, SQLite, bản debug, 20 bài của `shipping` chạy một luồng): khi còn vòng thì cuối lượt 1,6 GB, 82 luồng, 223 file mở và còn tăng; gỡ vòng thì đứng ở 0,6 GB, 7 luồng, 20 file mở. Mỗi app bị giữ lại tốn chừng 50 MB.
- **Ngày ghi / báo điều phối:** 27/12/2026

### Đi theo dữ liệu qua hơn 32 khách, hay nói là đã dừng

- **Cần gì:** `TenantDirectory::link_tenants` theo tối đa 32 khách từ một khách rồi dừng, và `LinkTenants::ensure_complete` vẫn trả `Ok`: nó chỉ nói về khách bị bỏ qua vì đang không phục vụ. Cần `ensure_complete` trả lỗi khi lượt đi bị cắt ở trần (đủ để người gọi biết mình chưa hỏi hết), và tốt hơn nữa là không có trần, hay đi tiếp được từ chỗ dừng.
- **Vì sao chung:** module nào có link, địa chỉ nhận tin hay mã đưa ra ngoài cũng phải hỏi mọi khách mà dữ liệu đã sang trước khi kết luận "không ai có". Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `shipping` (ngay: tưởng đã hỏi đủ thì tiền có thể vào nhầm đơn); `engage` (link trong thư).
- **Tạm thời trong module:** ghi giới hạn cho người vận hành (`DECISIONS.md`, Module `shipping`, "Tách, gộp khách").
- **Ngày ghi / báo điều phối:** 28/12/2026

### Chép khi tách, giữ bản của khách nhận khi gộp, ở hạng ổn định

- **Cần gì:** một cách khai ổn định trong `Relocation` cho bảng cài đặt của cả khách: tách thì khách mới nhận bản chép, gộp thì dòng của khách nhận giữ nguyên và dòng của khách kia bỏ (nay là `TablePolicy::TenantWide { on_split: Copy, on_merge: Skip }` ở `unstable::tenancy`).
- **Vì sao chung:** module nào có danh sách cài đặt mức khách (không theo nút) cũng phải trả lời câu "gộp thì theo bên nào"; không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `moderation` (ngay: từ khoá, nhóm từ đã tắt); module có danh sách mức khách về sau.
- **Tạm thời trong module:** dùng bản thử nghiệm, chỉ hai kiểu này (`DECISIONS.md`, mục Cách làm).
- **Ngày ghi / báo điều phối:** 28/12/2026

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

### Gộp khách: bản chép cùng ID ở một nhánh khác

- **Cần gì:** hai nhánh từng tách từ cùng một khách, cùng gộp vào một khách thứ ba, thì dòng chép từ nút trên của MỖI nhánh đều được giữ. Hai cách đều dùng được: (a) lúc gộp, dòng trùng khoá chính với một dòng khách nhận đang giữ ở nút KHÔNG nằm trên nhánh vừa về thì chèn với ID mới,
  các dòng đi cùng nó trỏ sang ID đó; (b) lúc tách, dòng chép nhận ID suy ra từ (ID gốc, khách nhận), kèm một cách biết dòng gốc của nó. Gộp về đúng khách cũ thì vẫn là một dòng như nay.
- **Vì sao chung:** `copy_on_split`, `copy_referenced`, `binding_below` giữ nguyên ID là việc của core; module nào có dữ liệu hay lệnh đặt ở nút trên cũng gặp. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (ngay: danh mục, thương hiệu, thuộc tính, quy tắc bán, nhóm hàng), `engage` (ngay: lệnh chặn người bình luận); `content`, `customers`, `inventory`, `promotions`, `shipping` (sau).
- **Tạm thời trong module:** `catalog` tự chèn lại quy tắc bán, nhóm hàng và lệnh ẩn, bản chạy thử cảnh báo với danh mục, thương hiệu, thuộc tính (`relocation/merging.rs`); `engage` nhờ người vận hành đặt lại lệnh ở nhánh gộp sau; người vận hành được dặn không gộp như vậy (`DECISIONS.md`, "GỘP: trước" mục 0 và 7).
- **Ngày ghi / báo điều phối:** 28/12/2026

### Gộp khách: dòng con của dòng chép theo dòng cha

- **Cần gì:** cách khai "dòng con chỉ chèn khi dòng cha cũng được chèn": khách nhận đã giữ dòng cha (bản của lần tách trước) thì dòng con của khách bị gộp không sang.
- **Vì sao chung:** bản ghi nhiều ngôn ngữ để chữ và SEO ở bảng con; hai bên cùng giữ một bản ghi thì phải chọn trọn bản của một bên. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog`, `content` (ngay).
- **Tạm thời trong module:** giữ hợp của hai bên: ngôn ngữ chỉ khách kia có thì vẫn sang; ghi cho người vận hành ở "GỘP: sau".
- **Ngày ghi / báo điều phối:** 28/12/2026

### Tách / gộp khách: chép khi tách, bỏ khi gộp về

- **Cần gì:** một cách khai cho bảng được chép sang khi tách mà lúc gộp về khách cũ thì không chèn dòng từng được chép (dòng khách nhận đã xoá trong lúc tách không trở lại), còn dòng khách kia tự tạo thì vẫn sang.
- **Vì sao chung:** danh sách nào thuộc cả khách mà mỗi bên tự sửa sau khi tách cũng gặp. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (từ đồng nghĩa; ngay); `moderation` (từ khoá; sau).
- **Tạm thời trong module:** ghi cho người vận hành ở "GỘP: sau".
- **Ngày ghi / báo điều phối:** 28/12/2026

### Bản chạy thử tách / gộp so gói của hai bên

- **Cần gì:** bản chạy thử cảnh báo khi gói của khách đích thiếu một module mà khách nguồn đang bật và có dữ liệu đi cùng, kèm tên module.
- **Vì sao chung:** module tắt thì không nghe được event báo đã tách / gộp xong; đúng với mọi module. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** cả mười module (ngay).
- **Tạm thời trong module:** `catalog` có job làm bù; người vận hành được dặn đặt gói trước ("TÁCH: trước").
- **Ngày ghi / báo điều phối:** 28/12/2026

### Kiểm và bù khi tách / gộp ở hạng ổn định

- **Cần gì:** đưa `unstable::tenancy::RelocationCheck` cùng `RelocationContext`, `RelocationKind`, `Narrowed`, `context.contribute` cho nó, `DormantContext::relocation_check`, và phần đọc bản chạy thử trong test (`TenantRelocations::plan`, `RelocationInput`) ra hạng ổn định.
- **Vì sao chung:** module nào có luật riêng về dữ liệu ở nút trên cũng cần góp ý vào bản chạy thử hay làm nốt trong transaction chép. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `catalog` (ngay); `content`, `customers` (sau).
- **Tạm thời trong module:** dùng bản thử nghiệm ở ba file (`DECISIONS.md`, "Cách làm").
- **Ngày ghi / báo điều phối:** 28/12/2026

## Core đã có, module chưa dùng

Ghi lý do ở đây; module chuyển sang rồi thì xoá mục.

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

### Hỏi một tài khoản có còn ở khách thuê này không

- **Cần gì:** trait ổn định trong kernel, vd `access::Accounts::known(tenant, &[UserId]) -> HashSet<UserId>`: tài khoản nào còn là người dùng của khách thuê này. `autoxide_auth::api::Users::find` trả lời được nhưng crate đó không thuộc phần ổn định; `access::AccountVerification` trả
  `None` cho cả "chưa có số điện thoại" lẫn "không có tài khoản" nên không phân biệt được.
- **Vì sao chung:** module nào giữ ID tài khoản cũng gặp sau khi tách khách thuê: dòng dữ liệu đi, tài khoản ở lại. Không thuộc ngành nào; không phụ thuộc database.
- **Module dùng:** `customers` (ngay: cho gộp hai hồ sơ khi tài khoản cũ đã ở lại khách kia; xoá theo email tới được hồ sơ của tài khoản không còn ở đây); `content` (sau: tác giả gắn tài khoản).
- **Tạm thời trong module:** nhân viên tự kiểm rồi gỡ tài khoản khỏi hồ sơ (`DELETE /customers/{id}/account`), quyền riêng.
- **Ngày ghi / báo điều phối:** 28/12/2026
