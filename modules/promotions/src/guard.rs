//! Chống dò mã: đếm số lần gõ mã không dùng được, theo tài khoản, địa chỉ mạng hay API key mà `orders` nêu. Quá mức thì mọi mã, đúng hay sai, đều bị từ chối như nhau cho tới hết
//! giờ, nên dò tiếp không biết thêm được gì.
//!
//! Đếm TRƯỚC khi xét rồi trả lại lần đếm của mã dùng được: hai lệnh gửi cùng lúc không lách qua được trần.

use std::collections::BTreeSet;
use std::time::Duration;

use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle};
use orders::api::Guesser;

use crate::codes::normalized;

const HOUR: Duration = Duration::from_secs(3600);
/// Gõ nhầm vài lần, thử vài mã cũ: vẫn thừa. Dò một mã 60 bit thì không đi tới đâu.
const PER_PERSON: u32 = 20;
/// Máy chủ của website gõ hộ mọi người mua của nó.
const PER_SERVER: u32 = 2_000;

pub(crate) struct Guesses {
    person: Throttle,
    server: Throttle,
    /// Mã này người này đã thử trong giờ này: xem lại giỏ hàng không tính thêm lần nào.
    again: Throttle,
}

/// Kết quả đếm một lượt gõ mã.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Counted {
    /// Đã quá mức: thử lại sau chừng này giây.
    pub retry_after: Option<u64>,
    /// Mã vừa bị tính một lần thử.
    codes: BTreeSet<String>,
}

impl Guesses {
    pub(crate) fn new() -> Result<Self, Error> {
        Ok(Guesses {
            person: Throttle::new("promotions", PER_PERSON, HOUR)?,
            server: Throttle::new("promotions", PER_SERVER, HOUR)?,
            again: Throttle::new("promotions", 1, HOUR)?,
        })
    }

    fn of(&self, guesser: Guesser<'_>) -> (&Throttle, String) {
        let throttle = if guesser.many { &self.server } else { &self.person };
        (throttle, format!("guess:{}", guesser.key))
    }

    /// Đếm một lần thử cho mỗi mã chưa thử trong giờ này. Hỏi trần chung TRƯỚC, kể cả với mã đã thử: gửi mỗi mã hai lần không lách qua được.
    pub(crate) async fn count(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        codes: &[String],
    ) -> Result<Counted, Error> {
        let (throttle, key) = self.of(guesser);
        let mut counted = Counted::default();
        let codes: BTreeSet<String> = codes.iter().map(|code| normalized(code)).collect();
        for code in codes {
            if let Outcome::Limited { retry_after } = throttle.hit(tenant, &key).await? {
                counted.retry_after = Some(retry_after);
                break;
            }
            // Bảng của core băm khoá này với khoá bí mật của máy chủ: không đọc ngược ra mã được.
            let again = self.again.hit(tenant, &format!("again:{}:{code}", guesser.key)).await?;
            if again.is_allowed() {
                counted.codes.insert(code);
            } else {
                throttle.refund(tenant, &key).await?;
            }
        }
        Ok(counted)
    }

    /// Các mã `right` hoá ra dùng được, hay không nói thêm gì cho người dò: trả lại lần đếm của chúng.
    pub(crate) async fn forgive(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        counted: &Counted,
        right: &[String],
    ) -> Result<(), Error> {
        let (throttle, key) = self.of(guesser);
        let right: BTreeSet<String> = right.iter().map(|code| normalized(code)).collect();
        for _ in right.intersection(&counted.codes) {
            throttle.refund(tenant, &key).await?;
        }
        Ok(())
    }

    /// Đã quá mức chưa, không tính thêm lần nào.
    pub(crate) async fn is_limited(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
    ) -> Result<bool, Error> {
        let (throttle, key) = self.of(guesser);
        if !throttle.hit(tenant, &key).await?.is_allowed() {
            return Ok(true);
        }
        throttle.refund(tenant, &key).await?;
        Ok(false)
    }
}
