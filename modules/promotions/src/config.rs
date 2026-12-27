//! Cài đặt của máy chủ. Khách thuê không đổi được: hạn mức của luật không phải thứ một cửa hàng tự nới.

use autoxide_kernel::config::{ConfigReader, Invalid, Setting, parse_in_range};

pub(crate) const LAW_PACK: Setting = Setting::new(
    "APP_PROMOTIONS_LAW_PACK",
    "Which law on promotions the server follows: `vn` (limits, goods that may not be promoted, notices to the authorities) or `none`, only for a server that sells nothing in Vietnam.",
)
.with_default("vn");

pub(crate) const LIMIT_MODE: Setting = Setting::new(
    "APP_PROMOTIONS_LIMIT_MODE",
    "What happens above the legal limit of a discount: `block` (a promotion above it cannot be turned on, and an order gets no more than the limit) or `warn` (staff are told, nothing is lowered).",
)
.with_default("block");

pub(crate) const NOTICE_DAYS: Setting = Setting::new(
    "APP_PROMOTIONS_NOTICE_DAYS",
    "How many days before a promotion ends the shop is told (1 to 60).",
)
.with_default("3");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Config {
    /// Theo luật Việt Nam.
    pub law: bool,
    /// Vượt hạn mức thì chặn; `false`: chỉ cảnh báo.
    pub enforce: bool,
    pub notice_days: i64,
}

impl Default for Config {
    fn default() -> Self {
        Config { law: true, enforce: true, notice_days: 3 }
    }
}

fn one_of(raw: &str, yes: &str, no: &str) -> Result<bool, String> {
    match raw.trim() {
        raw if raw == yes => Ok(true),
        raw if raw == no => Ok(false),
        _ => Err(format!("must be `{yes}` or `{no}`")),
    }
}

impl Config {
    pub(crate) fn read(reader: &mut ConfigReader<'_>) -> Result<Config, Invalid> {
        Ok(Config {
            law: reader.get_with(&LAW_PACK, |raw| one_of(raw, "vn", "none"))?,
            enforce: reader.get_with(&LIMIT_MODE, |raw| one_of(raw, "block", "warn"))?,
            notice_days: reader.get_with(&NOTICE_DAYS, |raw| parse_in_range(raw, 1, 60))?,
        })
    }
}
