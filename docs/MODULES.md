# Các module

Mỗi module phủ gì, và điều cần biết khi sửa. Lý do và giới hạn: [`DECISIONS.md`](DECISIONS.md), mục cùng tên.

**Tên chương trình** tạm là `axm`. Đổi tên: sửa `[[bin]] name` trong `server/Cargo.toml` (`main.rs` đọc lại qua `env!("CARGO_BIN_NAME")`), rồi sửa theo lỗi
biên dịch ở `server/tests/cli.rs` và dòng đầu `.env.example`.

**Thêm module:** `cargo autoxide new <tên> --dir /tmp/x`, chép crate vào `modules/<tên>`, thêm một dòng `.module(…)` ở `server/src/main.rs`, xếp vào một nửa
PostgreSQL ở `ci.yml`, khai `src/moderation.rs` (nếu muốn bộ quét đọc) thì thêm vào `server/tests/moderation.rs`, rồi thêm một mục ở đây. Bắt buộc chỉ có MCP; bảng dưới ghi thêm thứ nào module có làm (AI, thông báo, nhập / xuất file, tìm kiếm chung, số liệu tổng quan), thứ không làm thì khỏi ghi.

## `content`

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi việc quản trị của REST |
| AI | Có: khai ở `moderation.rs` |
| Thông báo | Có (`notice.rs`): bài chờ duyệt, lịch đăng / gỡ hỏng, bài mất chuyên mục hay tác giả vì nút dời chỗ; gộp. Trang quản trị phải có ba trang nêu ở `DECISIONS.md` |
| Nhập / xuất file | Có, CSV: bài, trang, chuyên mục, thẻ; chạy thử, lỗi theo dòng. Xuất: khung của core, có bộ lọc (exporter `content.entries`, `content.terms`). Chuyển hướng, vị trí, banner, tác giả: chưa làm, vì vài chục dòng và có ảnh hay tài khoản đi kèm; đọc / ghi qua API và MCP |
| Tìm kiếm chung | Có (`find.rs`): bài, trang, chuyên mục, thẻ, cùng tập với danh sách của module. Tác giả, chuyển hướng, vị trí, banner: không cần, vài chục dòng và mở từ màn hình của chúng |
| Số liệu tổng quan | Có (`figures.rs`): bài chờ duyệt; lịch đăng / gỡ hỏng trong 7 ngày. Số bài đang đăng: không cần, vì không phải việc phải làm và phải đếm cả bảng |

## `menus`

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi việc quản trị; đổi tên, vị trí menu là `update_menu`. Chuyển chỗ một mục: dùng `replace_menu_items` |
| AI | Có: khai ở `moderation.rs` |
| Thông báo | Không cần: mọi thay đổi do người làm, không có việc chờ xử lý; mục trỏ tới thứ đã gỡ thì website tự bỏ |
| Nhập / xuất file | Không cần: tối đa 200 mục, dạng cây, trỏ tới ID riêng của khách nên không thành bảng tính được; đọc / ghi đủ qua API và MCP |
| Tìm kiếm chung | Có (`find.rs`): menu theo tên, loại `menus.menu`, màn `menus.menus` |
| Số liệu tổng quan | Không cần: mỗi website chỉ vài menu và không có việc nào chờ người, nên đếm chúng không nói lên điều gì |

## `engage`

| Thứ | Ở module này |
| --- | --- |
| MCP | Có. Cố ý không có tool: nhập người đăng ký, tải file CSV, tìm / xuất / xoá theo email (lý do ở `DECISIONS.md`) |
| AI | Có: khai ở `moderation.rs`; bình luận, form chưa quét |
| Thông báo | Có (`notice.rs`): bài form mới, bình luận chờ xử lý, đợt gửi tự dừng; gộp theo giờ. Trang quản trị phải có ba trang nêu ở `DECISIONS.md` |
| Nhập / xuất file | Không dùng khung xuất của core (lý do ở `DECISIONS.md`). Bài form: xuất CSV (nhập thì không: bài do người ngoài gửi). Người đăng ký: xuất kèm bằng chứng đồng ý, nhập CSV có chạy thử và bắt buộc bằng chứng đồng ý. Bình luận: không nhập, không xuất hàng loạt. Định nghĩa form, đợt gửi: không cần, vài cái một, có cấu trúc lồng nhau, đọc / ghi qua API và MCP |
| Tìm kiếm chung | Có (`find.rs`): form (tên, khoá), danh sách bản tin (tên, khoá), đợt gửi (chủ đề). KHÔNG có bài gửi form, người đăng ký, bình luận: dữ liệu cá nhân (lý do ở `DECISIONS.md`) |
| Số liệu tổng quan | Có (`figures.rs`): bài form chưa đọc, bình luận chờ duyệt, người đang đăng ký bản tin (mỗi người một lần) |

- **Website phải sửa:** form và ô đăng ký bản tin gửi kèm `form_token` (và `challenge` khi máy chủ bật câu đố) cho người chưa đăng nhập, mỗi lần gửi một token
  mới (400 `engage.form_token_used`); trang huỷ đăng ký xử lý 404. **Khi nâng máy chủ:** đặt `AUTOXIDE_HTTP_PUBLIC_URL` (`https`) thay `APP_ENGAGE_API_URL`, dừng
  hết bản cũ rồi mới `migrate up`.
- **Trang quản trị phải sửa** (28/12/2026): tìm người đăng ký, dòng không gửi theo email thì gọi `POST …/subscribers/search`, `POST …/blocked/search`; `?email=` trên `GET` bị từ chối (400).
- **Khi nâng lên `m0009`** (28/12/2026): khách đã nối bản tin với một mục đích thì đăng ký đang chờ bấm link lúc nâng phải đăng ký lại (bản cũ không ghi mục đích đã đọc); đăng ký đã xác nhận không đổi gì.
- **Khi nâng lên `m0010`:** chỉ đụng khách từng nhận dữ liệu của khách khác. Đợt bản tin đang hẹn hay đang gửi mà khách khác xếp lượt thì dừng, kèm lý do `engage.newsletter_tenant_changed`: xem người nhận rồi hẹn lại.
  Đăng ký chờ xử lý mang thông báo của khách khác thì phải đăng ký lại. Link trong thư do khách khác gửi trước đó không mở được nữa (404).

`locales/vi.json` giữ thứ tự khoá, câu trùng với câu của core phải dịch y như core; `ERRORS.md` mỗi phần một mục. Kernel chỉ nhận MỘT
`PersonalData` và MỘT `SubjectData` mỗi module: mỗi phần viết `PersonPart` (theo tài khoản và theo email / số điện thoại), `people.rs` đăng ký chung. Kiểm email, số điện thoại: `modules_common::contact`. Migration `m0001`–`m0009` đã
lên `main` nên không sửa nữa: thêm file mới. Chạm nội dung người lạ hay dữ liệu cá nhân thì kiểm độc lập trước khi push.

## `catalog`

**Sản phẩm là một khối:** bản dịch, tuỳ chọn, biến thể, giá, danh mục, ảnh của một sản phẩm chung MỘT phiên bản (`ETag`). Mọi lệnh sửa
khoá dòng sản phẩm, kiểm `If-Match`, ghi, kiểm lại điều kiện bán nếu đang bán, rồi đổi phiên bản. Việc sau thêm phần mới vào khối này thì đi
đúng đường đó (`products_write.rs`).

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: khai cạnh REST, cùng permission, cùng service (`DECISIONS.md`) |
| AI | Có: khai ở `moderation.rs` |
| Thông báo | Có (`readiness/notice.rs`): hàng bị hay sắp bị ngừng bán; gộp |
| Nhập / xuất file | Có, CSV chạy nền: nhập và xuất qua khung của core; xuất có bộ lọc (exporter `catalog.products`, `catalog.categories`, `catalog.brands`) |
| Tìm kiếm chung | Có (`search/finder.rs`): hàng hoá (tên, SKU, mã vạch), danh mục, thương hiệu (tên). Bộ sưu tập, bảng giá, thuộc tính: không cần, vài chục cái một và có danh sách riêng. Giấy tờ: không khai, cần quyền riêng và mở từ sản phẩm của nó |
| Số liệu tổng quan | Có (`readiness/figures.rs`): số hàng đã bị ngừng bán, sắp bị ngừng bán vì thiếu điều kiện |

## `customers`

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi việc quản trị. Cố ý không có tool: nhập / xuất file, và phần của chính người mua (`/customers/me`). Điểm, hạng, quy tắc: lệnh của AI agent chờ người duyệt |
| AI | Quét chữ của chương trình khách hàng thường xuyên (`moderation.rs`). Hồ sơ khách khai không quét: dữ liệu cá nhân không gửi ra ngoài, và không ra trang nào (`DECISIONS.md`) |
| Thông báo | Có (`duplicates.rs`): hồ sơ mới nghi trùng, mỗi sáng một tin; cho người mua (`loyalty/notice.rs`): lên hạng, được nhân viên đặt hạng, xuống hạng, điểm sắp hết hạn. Trang giao diện phải có nêu ở `DECISIONS.md` |
| Nhập / xuất file | Có, CSV ngay trong request: nhập chạy thử, lỗi theo dòng, chỉ thêm; xuất lọc được, máy chủ không giữ bản nào. Nhóm, nhãn, địa chỉ, ghi chú: không cần, vài chục dòng hay là dữ liệu đọc từng người. Hội viên, sổ điểm: xuất qua khung của core (exporter `customers.members`, `customers.points`); số dư điểm mang sang: nhập trong request |
| Tìm kiếm chung | Có (`find.rs`): khách, chỉ khi gõ trọn một email hay số điện thoại. Theo tên: `POST /customers/search` |
| Số liệu tổng quan | Có (`figures.rs`): hồ sơ nghi trùng, khách mới trong 7 ngày, hội viên |

- **Mọi lệnh đổi dòng con của một khách khoá dòng khách trước** (`service.rs`), và email, số điện thoại chỉ ghi qua `contacts::hold`: đi đường khác là hỏng chống trùng.
- **Điểm chỉ đổi qua một cửa (`loyalty/book.rs`):** dòng sổ, việc đã xảy ra và túi điểm ghi cùng transaction. Số dư phải tính lại được từ các việc (`loyalty/purse.rs`): thêm loại thay đổi mới thì thêm vào `Fact` và `events_of`. Thêm lệnh mới thì gọi `Book`; test mới gọi `audit` ở cuối. Tin về đơn thì tính lại số đáng có (`loyalty/orders.rs::due`), đừng cộng trừ theo từng event.
- **Việc hằng ngày của chương trình chia chặng** (`loyalty/rounds.rs`): mỗi chặng một job, một người lỗi thì tách ra làm riêng. Đừng viết vòng lặp qua mọi hội viên trong một job.
- **Số giấy tờ tuỳ thân** chỉ đọc, ghi qua `loyalty/joining.rs`; đổi ID khách thì phải mã hoá lại, và cột mã hoá khai bằng `Manifest::sealed` (`lib.rs`).
- Thêm cột chứa dữ liệu của một người thì thêm vào `people.rs` (xuất, xoá) và `merge.rs`. Phần `/me` không bao giờ trả nhóm, nhãn, trạng thái, ghi chú, dấu nghi trùng. Kiểm độc lập trước khi push.

## `inventory`

**Số tồn chỉ đổi qua một cửa (`book.rs`):** dòng tồn, lô và dòng sổ ghi cùng transaction. Thêm lệnh mới thì gọi `Book`, không tự ghi ba bảng đó; test mới
gọi `audit` ở cuối: nó so lại toàn bộ sổ với số tồn. Thứ tự khoá: chứng từ → kho theo ID → cây tổ chức → dòng tồn theo ID (`DECISIONS.md`).
Lần giữ còn giữ hay đã đóng do các DÒNG của nó nói: đọc qua `standing.rs`, đừng tin riêng cột `status` của lần giữ. **Giá vốn đi cùng hàng:** mọi lệnh đưa hàng vào nói rõ giá (`book::Cost`), kể cả khi là "chưa biết"; phép tính
chỉ ở `worth.rs`. Số chiếc có số sê-ri của lô đổi qua `serials.rs`, khoá theo biến thể lấy SAU các dòng tồn. Trả lời nào có giá vốn thì lọc bằng `units_with_costs`. Phiếu mới có khoá gọi lại thì dùng `requests.rs`.

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi endpoint quản trị có tool cùng tên, cùng permission, cùng service |
| AI | Khai không quét (`moderation.rs`): mã, tên kho, địa chỉ, ghi chú chỉ nhân viên thấy; tên và ảnh hàng quét ở `catalog` |
| Thông báo | Có (`notice.rs`): hàng sắp hết và đã hết, gộp theo giờ; lô sắp hết hạn và vừa hết hạn, đầu ngày, mỗi lô nhiều nhất hai lần; đơn mua trễ hẹn, đầu ngày; phiếu chuyển tới nơi bị lệch, từng phiếu |
| Nhập / xuất file | Có, CSV qua khung của core. Nhập: tồn đầu kỳ, kiểm kê, giá vốn, nhà cung cấp, số sê-ri. Xuất, đều có bộ lọc: tồn (điền số đếm rồi nhập lại được), sổ kho, đơn mua, phiếu chuyển, số sê-ri. Nhập đơn mua, phiếu chuyển bằng file: không có, một phiếu là một khối nhiều dòng nên qua API và MCP |
| Tìm kiếm chung | Có (`find.rs`): kho theo mã và tên, lô theo mã, nhà cung cấp theo mã và tên, đơn mua và phiếu chuyển theo đúng số chứng từ, chiếc hàng theo đúng số sê-ri. Hàng: tìm ở `catalog`. Giữ hàng, phiếu kiểm: không cần, mở từ đơn hay danh sách của chúng |
| Số liệu tổng quan | Có (`find.rs`): số dòng tồn sắp hết, đã hết; phiếu chuyển lệch chờ giải quyết; đơn mua trễ hẹn. Giá trị tồn: thuộc `finance`; số từng dòng có ở danh sách tồn và file xuất |

## `orders`

**Mọi số tiền đi qua `totals.rs`** (nó gọi `modules-money`), mọi trạng thái tiền suy ra ở `balance.rs`: không cộng trừ ở chỗ khác. Đơn chỉ ghi qua `service::save`, lịch sử và event chỉ qua
`history::moved`. Việc với kho chỉ ghi Ý ĐỊNH trong transaction của đơn, `stock.rs` làm sau; không gọi module khác trong transaction ghi. Test mới gọi `audit` ở cuối: nó soát từng đồng của mọi đơn và đối
chiếu với kho. Thêm cột dữ liệu cá nhân thì thêm vào `people.rs`. Thứ tự khoá: đơn → cây tổ chức → trả hàng, khoản tiền → giỏ → bộ đếm số đơn (`DECISIONS.md`).

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi endpoint của nhân viên có tool cùng tên, cùng permission, cùng service; lệnh nhập đơn, ghi tiền, hoàn tiền, huỷ gọi lại không làm hai lần. Không cần: xuất file (dữ liệu cá nhân hàng loạt), phần của người mua (chỉ phiên của chính họ) |
| AI | Khai không quét (`moderation.rs`): chữ trong đơn là dữ liệu cá nhân, chỉ người mua và nhân viên đọc |
| Thông báo | Có (`notice.rs`): đơn mới (gộp 5 phút), đơn thiếu hàng, yêu cầu trả hàng cho cửa hàng; nhận đơn, chấp nhận, đang giao, đã giao, huỷ, trả lời trả hàng cho người mua (thông báo khi có tài khoản, thư khi không) |
| Nhập / xuất file | Xuất có, CSV có lọc: đơn, dòng đơn (dòng cộng lại đúng tổng đơn). Nhập: không cần, đơn là chứng từ ra đời từ một lần bán có giữ hàng và tính thuế |
| Tìm kiếm chung | Có (`find.rs`): số đơn gõ đủ; email, số điện thoại chỉ khi gõ trọn |
| Số liệu tổng quan | Có (`find.rs`): đơn chờ trả lời, doanh số hôm nay và 7 ngày, theo đơn vị được xem |

## `promotions`

**Phép tính ở `engine/`** là hàm thuần: không database, không đồng hồ, mọi phép tính tiền gọi `modules-money`. Loại khuyến mại mới thì thêm ở đó cùng test số tính tay, và cho bộ sinh ngẫu nhiên của `tests/engine.rs` biết nó. **Số đếm lượt chỉ đổi ở `uses.rs`.** Luật ở `law/vn.json`, có ngày
hiệu lực; không viết số vào code. Hàng cấm khuyến mại mà nhóm của `catalog` không nói được thì cửa hàng khai (`restricted.rs`). Giá vốn hỏi `inventory` "nếu có" (`offers/goods.rs`), không bao giờ ra câu trả lời. Mã giảm giá không bao giờ vào event, log, câu lỗi, địa chỉ request. Test mới gọi `audit` ở cuối: nó đối chiếu số đếm, sổ lượt và khoản giảm trong từng đơn. Thêm cột dữ liệu cá nhân thì thêm vào `people.rs`. Thứ tự khoá ghi ở đầu `service.rs`.

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi endpoint của nhân viên có tool cùng tên. Agent bật chương trình, bật tắt ở một nút, đổi mức giảm tối đa, thêm, sửa, bỏ, sinh mã thì chờ người duyệt; lời khai với pháp luật thì chỉ một người đang đăng nhập, và khai quà theo giá vốn thì cần cả `inventory.costs.read` ở nút gốc và mọi nút dưới |
| AI | Có (`moderation.rs`): tên và thể lệ hiện cho người mua, chỉ ra ngoài khi đang công khai. Tên nội bộ, ghi chú, mã, căn cứ pháp lý: không quét |
| Thông báo | Có (`notice.rs`): sắp hết hạn; hết lượt hay gần hết ngân sách. Mỗi chương trình một lần cho mỗi việc |
| Nhập / xuất file | Có, CSV qua khung của core: nhập mã; xuất mã, lượt dùng, chương trình (đủ số liệu cho hồ sơ), có bộ lọc. Nhập chương trình: không cần, phải qua phép kiểm luật trước khi bật |
| Tìm kiếm chung | Có (`find.rs`): chương trình theo tên. Mã: cố ý không, vì chữ gõ ở đó vào nhật ký truy cập |
| Số liệu tổng quan | Có (`find.rs`), 7 ngày qua, theo nút bán: số đơn dùng khuyến mại, tiền đã giảm, doanh thu các đơn đó |

## `shipping`

**Trạng thái của kiện chỉ đổi qua `moves.rs`** (kiện đi trước, đơn theo) và `follow.rs` (đơn đi trước, kiện theo); đi được bước nào do hàm thuần `steps::judge` quyết. Không gọi `orders` hay hãng trong transaction: ghi ý định, gọi, ghi kết quả. Tiền thu hộ chỉ qua `cash.rs`, cột `problem` chỉ qua `problems.rs`. Mọi điều
từ ngoài vào (hãng, file) ghi vào `shipping_update` trước rồi mới làm theo; tin của hãng chỉ gắn vào kiện lúc bắt tay làm (`updates::claim`). Test mới gọi `audit` ở cuối: nó đối chiếu mọi kiện với đơn và tiền. Kiện không được có cột tên, địa chỉ, số điện thoại người nhận. Bộ nối hãng viết thành module riêng theo `shipping::api::Carrier`, đăng ký TRƯỚC `shipping`; `tests/carrier.rs` là một bộ nối mẫu. Nhãn chỉ qua `labels.rs`: file có hạn 3 ngày, không ghi tên nhân viên vào file.

| Thứ | Ở module này |
| --- | --- |
| MCP | Có: mọi endpoint của nhân viên có tool cùng tên, cùng permission, cùng service. Không cần: nhãn (tên, địa chỉ người mua), phần của người mua và của hãng |
| AI | Khai không quét (`moderation.rs`): ghi chú chỉ nhân viên đọc, chữ về cách giao do người quản lý viết |
| Thông báo | Có (`notice.rs`): đang giao, giao hụt, sẵn sàng tới lấy, tới muộn cho người mua; giao hụt, hàng về, kiện vướng, trễ hẹn (kể cả đơn chưa gói), tiền thu hộ lệch, tin của hãng chờ quá một ngày cho cửa hàng. "Đã lấy", "đã giao": `orders` báo |
| Nhập / xuất file | Có, CSV qua khung của core: nhập trạng thái hàng loạt; xuất kiện có lọc. Bảng phí, vùng: không cần, đổi vài lần một năm |
| Tìm kiếm chung | Có (`find.rs`): mã vận đơn hay số đơn gõ đủ. Cách giao, vùng: không cần, vài chục dòng |
| Số liệu tổng quan | Có (`find.rs`): kiện chờ gửi, giao hụt, hàng về chờ xem, đang vướng, tiền thu hộ lệch, tin của hãng chờ quá một ngày; chi tiết ở `GET /shipping/stats` |

## `moderation`

| Thứ | Ở module này |
| --- | --- |
| MCP | Mọi endpoint có tool cùng permission, cùng service, trừ đặt khoá và bật AI: khoá không được đi qua hội thoại AI, và bật là việc của một người |
| AI | Khai không quét: từ khoá quét thì từ nào cũng khớp chính nó; cài đặt AI là mã và tên model |
| Thông báo | `moderation.items_waiting`, gộp; `moderation.ai_stopped` khi AI phải ngừng |
| Nhập / xuất file | Từ khoá của cửa hàng, CSV. Nhập: chạy thử, lỗi theo dòng. Xuất: khung xuất của core, exporter `moderation.keywords` (`export.rs`), file nhập lại được. Mục cần xem lại: không cần, vì là kết quả tính ra và tên hàng không được rời khỏi quyền đọc của nó. Cài đặt AI: không cần, một dòng và có khoá |
| Tìm kiếm chung | Không cần: thứ người ta tìm là hàng, bài, đã có ở module gốc; mục cần xem lại không có tên của riêng nó, và từ khoá tối đa 500 dòng, đã sắp A–Z |
| Số liệu tổng quan | Có (`figures.rs`): số mục đang chờ, bằng `total` của `GET /moderation/items?count=true`. Lượt AI đã dùng, đang chờ: `GET /moderation/ai` |
