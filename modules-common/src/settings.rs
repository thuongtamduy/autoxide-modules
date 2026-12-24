//! Kiểm một cài đặt của khách trước khi lưu (`SettingGuard` của core): đọc bộ cài đặt trước và sau lệnh lưu bằng CÙNG hàm mà module đọc
//! lúc chạy, rồi chỉ từ chối điều mà lệnh này làm hỏng.

use std::collections::HashMap;
use std::sync::Arc;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::{
    ProposedSetting, SettingValue, TenantContext, TenantSetting, TenantSettings,
};

/// Các cài đặt của một khách ở một thời điểm.
struct Fixed(HashMap<&'static str, String>);

#[autoxide_kernel::async_trait]
impl TenantSettings for Fixed {
    async fn get(
        &self,
        _: &TenantContext,
        setting: &TenantSetting,
    ) -> Result<Option<SettingValue>, Error> {
        Ok(self.0.get(setting.name()).map(SettingValue::new))
    }
}

/// Các cài đặt `own` của khách ngay trước lệnh lưu và ngay sau nó. Lấy từ chính lệnh lưu chứ không từ cache cài đặt, nên hai lệnh nối nhau
/// luôn thấy nhau. Cài đặt ngoài `own`: coi như chưa đặt.
pub fn around(
    proposed: &ProposedSetting<'_>,
    own: &[TenantSetting],
) -> (Arc<dyn TenantSettings>, Arc<dyn TenantSettings>) {
    let stored = own.iter().filter_map(|one| Some((one.name(), proposed.other(one)?.to_owned())));
    let before: HashMap<&'static str, String> = stored.collect();
    let mut after = before.clone();
    if let Some(changed) = own.iter().find(|one| one.name() == proposed.name()) {
        match proposed.text() {
            Some(value) => after.insert(changed.name(), value.to_owned()),
            None => after.remove(changed.name()),
        };
    }
    (Arc::new(Fixed(before)), Arc::new(Fixed(after)))
}

/// Lỗi đầu tiên có ở `after` mà chưa có ở `before`. Chỗ sai có từ trước thì không cản: người quản trị sửa dần từng cài đặt được.
pub fn introduced(before: &[Error], after: Vec<Error>) -> Option<Error> {
    let same = |one: &Error, other: &Error| {
        one.code() == other.code() && one.to_string() == other.to_string()
    };
    after.into_iter().find(|error| !before.iter().any(|known| same(known, error)))
}
