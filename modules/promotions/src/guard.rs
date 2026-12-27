//! Chống dò mã: đếm số mã KHÁC NHAU không dùng được mà một người gõ trong một giờ. Quá mức thì mọi mã, đúng hay sai, đều bị từ chối như nhau tới hết giờ, nên dò tiếp không biết
//! thêm được gì.
//!
//! - **Chỉ mã sai mới đếm**, và đếm sau khi đã xét: bốn mươi người cùng một mạng, mỗi người một mã đúng, không ai khoá ai.
//! - **Đang bị khoá thì không xét mã nào**, cũng không ghi là đã thử: mã gõ lúc bị khoá thì hết khoá gõ lại vẫn phải tính như mã mới.
//! - **Câu trả lời chỉ ra khỏi đây sau khi đếm xong**, và mỗi người chỉ được xét chừng [`AT_ONCE`] mã cùng một lúc: bắn cả nghìn lệnh cùng lúc không biết thêm được bao nhiêu.
//! - **Một tài khoản** gõ ở đâu cũng đếm chung: website, nhập đơn, thử giỏ. API key của nó đếm riêng, nên người gõ nhầm không làm các quầy dừng lại.
//! - **Máy chủ của website** gõ hộ mọi người mua: đếm riêng từng giỏ, nên một kẻ dò chỉ khoá chính giỏ của nó. Trần chung của máy chủ đầy (một kẻ mở cả nghìn giỏ) thì mỗi giỏ chỉ còn được sai
//!   MỘT lần mỗi giờ; mã đúng ngay lần đầu vẫn dùng được, nên website không ngừng nhận mã. Vậy nhiều nhất mỗi giờ là 20.000 mã, cộng một mã cho mỗi giỏ đang có.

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
/// Phần mềm của chính cửa hàng (các quầy, nhập đơn hộ) dùng một API key.
const PER_SOFTWARE: u32 = 1_000;
const PER_SERVER: u32 = 20_000;
/// Số mã đang xét cùng lúc của một người. Quá thì chờ vài giây, không phải một giờ: nhiều người thật có thể đứng sau cùng một địa chỉ.
const AT_ONCE: u32 = 60;
const MOMENT: Duration = Duration::from_secs(5);

pub(crate) struct Guesses {
    person: Throttle,
    software: Throttle,
    server: Throttle,
    /// Mã này người này đã thử trong giờ này: xem lại giỏ hàng không tính thêm lần nào.
    again: Throttle,
    /// Khoá một người lại: chạm vào là khoá.
    close: Throttle,
    /// Hỏi khoá đó có đang đóng không. Cùng khoá đếm với `close` nhưng trần không ai tới, nên hỏi bao nhiêu lần cũng không tự đóng.
    look: Throttle,
    /// Mã đang xét dở; lần nào xong thì trả lại chỗ, máy chủ dừng giữa chừng thì chỗ tự trống sau một phút.
    now: Throttle,
}

impl Guesses {
    pub(crate) fn new() -> Result<Self, Error> {
        let of = |limit| Throttle::new("promotions", limit, HOUR);
        Ok(Guesses {
            person: of(PER_PERSON)?,
            software: of(PER_SOFTWARE)?,
            server: of(PER_SERVER)?,
            again: of(1)?,
            close: of(0)?,
            look: of(1_000_000_000)?,
            now: Throttle::new("promotions", AT_ONCE, Duration::from_secs(60))?
                .with_lock(MOMENT)?,
        })
    }

    /// Những ai bị đếm cho lần gõ này: (trần, tên). Người hẹp nhất đứng đầu.
    fn counted(&self, guesser: Guesser<'_>) -> Vec<(&Throttle, String)> {
        if !guesser.many {
            return vec![(&self.person, guesser.key.to_owned())];
        }
        match guesser.buyer {
            Some(buyer) => vec![
                // Chỉ tên giỏ: đổi API key không được thêm lần gõ nào cho cùng một giỏ.
                (&self.person, format!("buyer:{buyer}")),
                (&self.server, guesser.key.to_owned()),
            ],
            None => vec![(&self.software, format!("{}:-", guesser.key))],
        }
    }

    /// Trước khi xét các mã `codes`: người gõ có phải chờ không, bao nhiêu giây. Được xét thì xong phải gọi [`leave`](Self::leave).
    pub(crate) async fn enter(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        codes: &[String],
    ) -> Result<Option<u64>, Error> {
        if codes.is_empty() {
            return Ok(None);
        }
        if let Some(seconds) = self.locked(tenant, guesser).await? {
            return Ok(Some(seconds));
        }
        let key = self.now_key(guesser);
        for _ in codes {
            if let Outcome::Limited { retry_after } = self.now.hit(tenant, &key).await? {
                return Ok(Some(retry_after));
            }
        }
        Ok(None)
    }

    pub(crate) async fn leave(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        codes: &[String],
    ) -> Result<(), Error> {
        let key = self.now_key(guesser);
        for _ in codes {
            self.now.refund(tenant, &key).await?;
        }
        Ok(())
    }

    fn now_key(&self, guesser: Guesser<'_>) -> String {
        let who = self.counted(guesser).into_iter().next().map(|(_, who)| who);
        format!("now:{}", who.unwrap_or_default())
    }

    /// Ghi các mã sai `wrong`, rồi nói người gõ có đang bị khoá không: số giây phải chờ. Bị khoá thì bên gọi phải bỏ mọi điều vừa biết về các mã.
    pub(crate) async fn judge(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        wrong: impl IntoIterator<Item = &String>,
    ) -> Result<Option<u64>, Error> {
        if let Some(seconds) = self.locked(tenant, guesser).await? {
            return Ok(Some(seconds));
        }
        let counted = self.counted(guesser);
        let wrong: BTreeSet<String> = wrong.into_iter().map(|code| normalized(code)).collect();
        for code in wrong {
            let Some((_, narrow)) = counted.first() else { continue };
            // Bảng của core băm khoá này với khoá bí mật của máy chủ: không đọc ngược ra mã được.
            if !self.again.hit(tenant, &format!("again:{narrow}:{code}")).await?.is_allowed() {
                continue;
            }
            for (throttle, who) in &counted {
                if throttle.hit(tenant, &format!("guess:{who}")).await?.is_allowed() {
                    continue;
                }
                if guesser.many && *who == guesser.key {
                    tracing::warn!(
                        "a website server typed so many wrong discount codes that the cart of each further wrong code is refused for an hour"
                    );
                }
                // Chỉ khoá người vừa gõ, kể cả khi cái đầy là trần chung của máy chủ: khoá cả máy chủ thì một kẻ mở nhiều giỏ làm mọi người mua khác mất mã.
                let _ = self.close.hit(tenant, &closed(narrow)).await?;
                return self.locked(tenant, guesser).await;
            }
        }
        // Lệnh khác của cùng người vừa khoá trong lúc lệnh này đang xét.
        self.locked(tenant, guesser).await
    }

    /// Đang bị khoá không, không tính thêm lần nào.
    pub(crate) async fn locked(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
    ) -> Result<Option<u64>, Error> {
        let who = self.counted(guesser).into_iter().next().map(|(_, who)| closed(&who));
        if let Some(who) = who
            && let Outcome::Limited { retry_after } = self.look.hit(tenant, &who).await?
        {
            return Ok(Some(retry_after));
        }
        Ok(None)
    }
}

fn closed(who: &str) -> String {
    format!("closed:{who}")
}
