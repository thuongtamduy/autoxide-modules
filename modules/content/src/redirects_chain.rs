//! Chặn vòng và chuỗi dài của chuyển hướng khi tạo / sửa.
//!
//! Các phạm vi là một không gian địa chỉ với người đọc: `site` ghi địa chỉ đầy đủ, `post` / `category` / `tag` ghi địa chỉ mà
//! website đọc dưới tiền tố của loại đó (`public.rs::resolve` tra `site` rồi phạm vi kia; đích `/…` ghép tiền tố). Vì vậy đi
//! theo ĐỊA CHỈ ĐẦY ĐỦ, qua mọi phạm vi. Khách có nhiều website với tiền tố khác nhau thì một chuyển hướng có một địa chỉ ở mỗi
//! bộ tiền tố, và xét gộp cả (địa chỉ là chung cả khách, như mọi chuyển hướng của website khác).
//!
//! Một địa chỉ có thể có hai chuyển hướng (`site` và phạm vi kia). `resolve` chỉ dùng một (thường là `site`), nhưng ở đây xét CẢ HAI: website
//! không thấy chuyển hướng `site` (của nhánh khác) thì dùng `post`, và xoá chuyển hướng `site` là chuyển hướng `post` có tác
//! dụng ngay — xoá không phải kiểm lại vòng. Đổi lại, hiếm khi một chuyển hướng bị từ chối vì vòng qua chuyển hướng đang bị
//! che.
//!
//! Chuyển hướng tự động không tạo được vòng thật nên `redirects_auto.rs` không gọi tới đây: nó chỉ trỏ tới địa chỉ ĐANG
//! đăng (bản đăng thắng mọi chuyển hướng ở đó), và mục thôi đăng thì nó thành 410. Nhưng nó có thể khép một vòng trên dữ
//! liệu (chuyển hướng tay ở địa chỉ mới của bài, bị bài che), nên mỗi địa chỉ chỉ đi qua một lần.
//!
//! Chỉ đi trong một ngôn ngữ: đích `/…` của một chuyển hướng luôn ở ngôn ngữ của nó, trừ khi gõ sẵn tiền tố của ngôn ngữ khác, và từ
//! ngôn ngữ không mặc định thì không trỏ sang ngôn ngữ khác bằng `/…` được (`href` thêm tiền tố của chính nó), nên không có vòng nào
//! qua hai ngôn ngữ.
//!
//! Giới hạn: tính theo tiền tố lúc ghi. Khách đổi tiền tố sau đó thì các chuyển hướng cũ không kiểm lại.

use std::collections::HashSet;

use autoxide_kernel::db::{Cond, Queries as _, TenantTx};
use autoxide_kernel::error::Error;

use crate::addresses::{Mounts, PREFIXED, without_language};
use crate::redirects::{Redirect, SITE};

/// Số chuyển hướng liên tiếp tối đa người đọc phải đi qua (kể cả chuyển hướng đang ghi). Chuỗi dài làm chậm trang và
/// máy tìm kiếm bỏ theo sau vài bước.
const MAX_CHAIN: usize = 5;

/// `row` sắp ghi không khép vòng (`content.redirect_loop`) và không làm chuỗi quá [`MAX_CHAIN`] chuyển hướng
/// (`content.redirect_chain_too_long`). Đi xuôi từ đích của nó, đi ngược từ nguồn của nó; bản cũ của chính `row` (khi
/// sửa) không tính. `mounts`: tiền tố ở các website của khách.
pub(crate) async fn check(
    transaction: &TenantTx,
    row: &Redirect,
    mounts: &Mounts,
) -> Result<(), Error> {
    let walk = Walk { transaction, row, mounts };
    let own: HashSet<String> = mounts.full(&row.scope, &row.from_path).into_iter().collect();
    let mut forward = 0;
    let mut seen = HashSet::new();
    let mut level: HashSet<String> = targets(mounts, row).into_iter().collect();
    while !level.is_empty() {
        if !level.is_disjoint(&own) {
            return Err(loop_error());
        }
        let found = walk.leaving(&level).await?;
        if found.is_empty() {
            break;
        }
        forward += 1;
        if forward >= MAX_CHAIN {
            return Err(chain_error());
        }
        seen.extend(level);
        level = found.iter().flat_map(|found| targets(mounts, found)).collect();
        level.retain(|address| !seen.contains(address));
    }
    // Đi ngược theo từng tầng: tầng sau là nguồn của mọi chuyển hướng trỏ tới tầng trước.
    let mut backward = 0;
    let mut seen = HashSet::new();
    let mut level = own;
    while !level.is_empty() {
        let found = walk.arriving(&level).await?;
        seen.extend(level);
        level =
            found.iter().flat_map(|found| mounts.full(&found.scope, &found.from_path)).collect();
        level.retain(|address| !seen.contains(address));
        if level.is_empty() {
            break;
        }
        backward += 1;
        if backward + 1 + forward > MAX_CHAIN {
            return Err(chain_error());
        }
    }
    Ok(())
}

/// Đích của `row` khi ở trong site, dạng địa chỉ đầy đủ như người đọc được dẫn tới: không kể tiền tố ngôn ngữ gõ sẵn (`/en/a` ở bản
/// tiếng Anh là `/a`; dòng ghi từ trước còn mang nó).
fn targets(mounts: &Mounts, row: &Redirect) -> Vec<String> {
    let Some(path) = row.to_path.as_deref() else { return Vec::new() };
    let full = mounts.full(&row.scope, path);
    full.iter().map(|address| without_language(&row.locale, address)).collect()
}

struct Walk<'a> {
    transaction: &'a TenantTx,
    row: &'a Redirect,
    mounts: &'a Mounts,
}

impl Walk<'_> {
    /// Các chuyển hướng khác có nguồn ở một địa chỉ trong `level`.
    async fn leaving(&self, level: &HashSet<String>) -> Result<Vec<Redirect>, Error> {
        let mut found = self.find(Redirect::FROM_PATH.is_in(self.stored(level))).await?;
        // Câu lọc không phân biệt phạm vi: `/a` của website và `/a` của bài viết là hai địa chỉ.
        found.retain(|found| {
            let from = self.mounts.full(&found.scope, &found.from_path);
            from.iter().any(|address| level.contains(address))
        });
        Ok(found)
    }

    /// Các chuyển hướng khác có đích ở một địa chỉ trong `level`.
    async fn arriving(&self, level: &HashSet<String>) -> Result<Vec<Redirect>, Error> {
        let mut stored = self.stored(level);
        // Dòng ghi từ trước còn mang tiền tố ngôn ngữ trong đích.
        let language = &self.row.locale;
        stored.extend(level.iter().map(|address| match address.as_str() {
            "/" => format!("/{language}"),
            address => format!("/{language}{address}"),
        }));
        let stored = stored.into_iter().map(Some);
        let mut found = self.find(Redirect::TO_PATH.is_in(stored)).await?;
        found.retain(|found| targets(self.mounts, found).iter().any(|to| level.contains(to)));
        Ok(found)
    }

    /// Các đường dẫn như ghi trong bảng (ở phạm vi nào đó) của các địa chỉ đầy đủ `level`.
    fn stored(&self, level: &HashSet<String>) -> HashSet<String> {
        level.iter().flat_map(|address| self.mounts.stored(address)).collect()
    }

    async fn find(&self, paths: Cond<Redirect>) -> Result<Vec<Redirect>, Error> {
        self.transaction
            .find::<Redirect>()
            // `locale`, `scope` đứng trước đường dẫn trong index của cả nguồn lẫn đích.
            .filter(Redirect::LOCALE.eq(self.row.locale.clone()))
            .filter(Redirect::SCOPE.is_in(scopes()))
            .filter(paths)
            .filter(Redirect::ID.ne(self.row.id))
            .all()
            .await
    }
}

/// Mọi phạm vi, để câu lọc đi đúng index (`scope` đứng trước đường dẫn).
pub(crate) fn scopes() -> Vec<String> {
    std::iter::once(SITE).chain(PREFIXED).map(str::to_owned).collect()
}

fn loop_error() -> Error {
    Error::conflict("content.redirect_loop", "This redirect would lead back to its own address.")
}

fn chain_error() -> Error {
    Error::conflict(
        "content.redirect_chain_too_long",
        "Readers would follow more than {max} redirects in a row; point the redirects straight to the final address.",
    )
    .with_param("max", MAX_CHAIN)
}
