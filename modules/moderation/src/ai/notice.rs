//! Lưu ý mà người bật AI phải đọc và xác nhận (`notice.json`). Là DỮ LIỆU: luật đổi thì sửa chữ và đổi `version`; ai bật từ đó phải xác nhận bản
//! mới, cửa hàng đang chạy thì không bị ngắt (`docs/DECISIONS.md`, mục Module `moderation`, "Căn cứ pháp lý của phần AI").

use std::sync::OnceLock;

use autoxide_kernel::error::Error;
use serde::Deserialize;

use crate::pack::Names;

const NOTICE: &str = include_str!("notice.json");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Notice {
    pub version: String,
    pub title: Names,
    pub points: Vec<Names>,
}

pub(crate) fn notice() -> Result<&'static Notice, Error> {
    static READ: OnceLock<Result<Notice, String>> = OnceLock::new();
    let read = READ.get_or_init(|| serde_json::from_str(NOTICE).map_err(|error| error.to_string()));
    read.as_ref().map_err(|error| Error::internal(format!("the notice about AI: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn du_hai_ngon_ngu() {
        let notice = notice().unwrap();
        assert!(notice.version.len() <= 32 && notice.points.len() > 3);
        for names in notice.points.iter().chain([&notice.title]) {
            assert_eq!(names.keys().collect::<Vec<_>>(), ["en", "vi"]);
        }
    }
}
