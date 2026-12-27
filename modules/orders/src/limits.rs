//! Giới hạn số lần của các endpoint không cần đăng nhập, đếm trong database nên đúng cả khi chạy nhiều máy chủ. Khoá là địa chỉ mạng (băm, bảng không chứa địa chỉ thô) hay tài
//! khoản. Gọi trước mọi transaction ghi.

use std::time::Duration;

use autoxide_kernel::access::Principal;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle, address_key};
use modules_common::caller::own_session;

use crate::api::Typist;

const HOUR: Duration = Duration::from_secs(3600);

/// Việc bị đếm, mỗi việc một trần theo giờ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Limited {
    /// Đặt hàng: mỗi đơn giữ hàng thật, nên không để một nơi giữ hết kho.
    Checkout,
    /// Mở đơn bằng số và mã. Mã 256 bit không dò được; trần này chỉ chặn tốn tài nguyên.
    Lookup,
    /// Giỏ mới của khách vãng lai.
    NewCart,
}

/// Ai đang gọi, thành khoá đếm; `true`: máy chủ của website gọi hộ mọi người mua bằng API key.
fn caller(name: &str, principal: Option<&Principal>, client: &ClientInfo) -> (String, bool) {
    match (principal.and_then(own_session), principal, client.ip) {
        (Some(user), _, _) => (format!("{name}:user:{user}"), false),
        (None, Some(server), _) => (format!("{name}:key:{}", server.user_id()), true),
        (None, None, Some(ip)) => (address_key(name, ip), false),
        // Không biết địa chỉ (request không qua socket): chung một khoá, chặn nhầm còn hơn bỏ giới hạn.
        (None, None, None) => (format!("{name}:unknown"), false),
    }
}

/// Ai đang gõ mã giảm giá ở website: tài khoản, API key, hay địa chỉ mạng.
pub(crate) fn typist(principal: Option<&Principal>, client: &ClientInfo) -> Typist {
    principal.map_or_else(|| Typist::stranger(caller("codes", None, client).0), Typist::of)
}

pub(crate) struct Limits {
    checkout: Throttle,
    lookup: Throttle,
    new_cart: Throttle,
    server: Throttle,
}

impl Limits {
    pub(crate) fn new() -> Result<Self, Error> {
        Ok(Limits {
            checkout: Throttle::new("orders", 30, HOUR)?,
            lookup: Throttle::new("orders", 120, HOUR)?,
            new_cart: Throttle::new("orders", 300, HOUR)?,
            server: Throttle::new("orders", 6000, HOUR)?,
        })
    }

    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        what: Limited,
        principal: Option<&Principal>,
        client: &ClientInfo,
    ) -> Result<(), Error> {
        let (throttle, name) = match what {
            Limited::Checkout => (&self.checkout, "checkout"),
            Limited::Lookup => (&self.lookup, "lookup"),
            Limited::NewCart => (&self.new_cart, "cart"),
        };
        // Máy chủ của website: một trần riêng, rộng hơn.
        let (key, many) = caller(name, principal, client);
        let throttle = if many { &self.server } else { throttle };
        match throttle.hit(tenant, &key).await? {
            Outcome::Allowed => Ok(()),
            Outcome::Limited { retry_after } => Err(Error::too_many_requests(
                "orders.too_many_requests",
                "Too many requests. Try again in {seconds} seconds.",
            )
            .with_param("seconds", retry_after)
            .with_retry_after(retry_after)),
        }
    }
}
