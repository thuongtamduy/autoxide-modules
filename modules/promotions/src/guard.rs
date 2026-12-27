//! Chống dò mã: đếm số mã KHÁC NHAU không dùng được mà một người gõ trong một giờ. Quá mức thì mọi mã, đúng hay sai, đều bị từ chối như nhau tới hết giờ, nên dò tiếp không biết
//! thêm được gì.
//!
//! - **Chỉ mã sai mới đếm**, và đếm sau khi đã xét: bốn mươi người cùng một mạng, mỗi người một mã đúng, không ai khoá ai.
//! - **Câu trả lời chỉ ra khỏi đây sau khi đếm xong.** Bắn nhiều lệnh cùng lúc thì lệnh nào đếm quá mức sẽ bị giữ câu trả lời lại, và mã đúng tìm được sau lúc khoá cũng vậy.
//! - **Máy chủ của website** gõ hộ mọi người mua: đếm riêng từng giỏ, nên một kẻ dò chỉ khoá chính nó. Trần chung của máy chủ cao hơn nhiều, chỉ để chặn dò bằng rất nhiều giỏ.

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
const PER_SERVER: u32 = 20_000;

pub(crate) struct Guesses {
    person: Throttle,
    server: Throttle,
    /// Mã này người này đã thử trong giờ này: xem lại giỏ hàng không tính thêm lần nào.
    again: Throttle,
    /// Khoá một người lại: chạm vào là khoá.
    close: Throttle,
    /// Hỏi khoá đó có đang đóng không. Cùng khoá đếm với `close` nhưng trần không ai tới, nên hỏi bao nhiêu lần cũng không tự đóng.
    look: Throttle,
}

impl Guesses {
    pub(crate) fn new() -> Result<Self, Error> {
        let of = |limit| Throttle::new("promotions", limit, HOUR);
        Ok(Guesses {
            person: of(PER_PERSON)?,
            server: of(PER_SERVER)?,
            again: of(1)?,
            close: of(0)?,
            look: of(1_000_000_000)?,
        })
    }

    /// Những ai bị đếm cho lần gõ này: (trần, tên). Người hẹp nhất đứng đầu.
    fn counted(&self, guesser: Guesser<'_>) -> Vec<(&Throttle, String)> {
        if !guesser.many {
            return vec![(&self.person, guesser.key.to_owned())];
        }
        let buyer = guesser.buyer.map(|buyer| (&self.person, format!("{}:{buyer}", guesser.key)));
        buyer.into_iter().chain([(&self.server, guesser.key.to_owned())]).collect()
    }

    /// Ghi các mã sai `wrong`, rồi nói người gõ có đang bị khoá không: số giây phải chờ. Bị khoá thì bên gọi phải bỏ mọi điều vừa biết về các mã.
    pub(crate) async fn judge(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
        wrong: impl IntoIterator<Item = &String>,
    ) -> Result<Option<u64>, Error> {
        let counted = self.counted(guesser);
        let wrong: BTreeSet<String> = wrong.into_iter().map(|code| normalized(code)).collect();
        for code in wrong {
            let Some((_, who)) = counted.first() else { continue };
            // Bảng của core băm khoá này với khoá bí mật của máy chủ: không đọc ngược ra mã được.
            if !self.again.hit(tenant, &format!("again:{who}:{code}")).await?.is_allowed() {
                continue;
            }
            for (throttle, who) in &counted {
                if !throttle.hit(tenant, &format!("guess:{who}")).await?.is_allowed() {
                    let _ = self.close.hit(tenant, &closed(who)).await?;
                    if guesser.many && *who == guesser.key {
                        tracing::warn!(
                            "a website server typed so many wrong discount codes that all its codes are refused for an hour"
                        );
                    }
                }
            }
        }
        self.locked(tenant, guesser).await
    }

    /// Đang bị khoá không, không tính thêm lần nào.
    pub(crate) async fn locked(
        &self,
        tenant: &TenantContext,
        guesser: Guesser<'_>,
    ) -> Result<Option<u64>, Error> {
        for (_, who) in self.counted(guesser) {
            if let Outcome::Limited { retry_after } = self.look.hit(tenant, &closed(&who)).await? {
                return Ok(Some(retry_after));
            }
        }
        Ok(None)
    }
}

fn closed(who: &str) -> String {
    format!("closed:{who}")
}
