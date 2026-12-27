//! Người mua xem hành trình đơn của mình: người đăng nhập theo tài khoản, khách vãng lai bằng số đơn và mã. Ai được xem do `orders` quyết (`Orders::order_of_buyer`), và mọi cách sai trả lời
//! như nhau: không có đơn đó.

use autoxide_kernel::access::Principal;
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::http::ClientInfo;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::throttle::{Outcome, Throttle, address_key};
use modules_common::caller::own_session;
use orders::api::{BuyerProof, OrderInfo};
use uuid::Uuid;

use crate::entity::{History, Parcel};
use crate::service::{CARRIER, ShippingService};

const HOUR: std::time::Duration = std::time::Duration::from_secs(3600);
/// Đủ cho mọi hành trình thật.
const STEPS_MAX: u64 = 200;

/// Kiện cùng hành trình của nó.
pub(crate) struct Journey {
    pub parcel: Parcel,
    pub steps: Vec<History>,
}

/// Giới hạn số lần tra của người lạ. Mã 256 bit không dò được; trần này chỉ chặn tốn tài nguyên.
pub(crate) struct Limits {
    stranger: Throttle,
    server: Throttle,
}

impl Limits {
    pub(crate) fn new() -> Result<Self, Error> {
        Ok(Limits {
            stranger: Throttle::new("shipping", 120, HOUR)?,
            server: Throttle::new("shipping", 6000, HOUR)?,
        })
    }

    pub(crate) async fn check(
        &self,
        tenant: &TenantContext,
        principal: Option<&Principal>,
        client: &ClientInfo,
    ) -> Result<(), Error> {
        let (throttle, key) = match (principal.and_then(own_session), principal, client.ip) {
            (Some(user), _, _) => (&self.stranger, format!("lookup:user:{user}")),
            // Máy chủ của website gọi hộ mọi người mua bằng API key: một trần riêng, rộng hơn.
            (None, Some(server), _) => (&self.server, format!("lookup:key:{}", server.user_id())),
            (None, None, Some(ip)) => (&self.stranger, address_key("lookup", ip)),
            // Không biết địa chỉ: chung một khoá, chặn nhầm còn hơn bỏ giới hạn.
            (None, None, None) => (&self.stranger, "lookup:unknown".to_owned()),
        };
        match throttle.hit(tenant, &key).await? {
            Outcome::Allowed => Ok(()),
            Outcome::Limited { retry_after } => Err(Error::too_many_requests(
                "shipping.too_many_requests",
                "Too many requests. Try again in {seconds} seconds.",
            )
            .with_param("seconds", retry_after)
            .with_retry_after(retry_after)),
        }
    }
}

/// Tài khoản của người đang tự xem đơn của mình; bên gọi khác bị từ chối.
pub(crate) fn account(principal: &Principal) -> Result<Uuid, Error> {
    own_session(principal).ok_or_else(|| {
        Error::forbidden(
            "shipping.own_session_required",
            "Only the person themselves can do this, signed in to the website: not an API key, an app, an AI agent or support staff.",
        )
    })
}

impl ShippingService {
    pub(crate) async fn journeys(
        &self,
        tenant: &TenantContext,
        proof: BuyerProof<'_>,
    ) -> Result<(OrderInfo, Vec<Journey>), Error> {
        let order = self.orders.order_of_buyer(tenant, proof).await.map_err(|error| {
            if error.code() == "orders.order_not_found" {
                crate::errors::order_not_found()
            } else {
                error
            }
        })?;
        let read = tenant.db().read_latest();
        let find = read.find::<Parcel>().filter(Parcel::ORDER_ID.eq(order.id));
        let mut found = Vec::new();
        for parcel in find.order_asc(Parcel::POSITION).limit(50).all().await? {
            let find = read.find::<History>().filter(History::PARCEL_ID.eq(parcel.id));
            let mut steps = find.order_desc(History::ID).limit(STEPS_MAX).all().await?;
            // Tin của hãng tới muộn thì người mua vẫn xem được; điều nhân viên ghi mà không đổi gì (đóng việc) là chuyện trong cửa hàng.
            steps.retain(|step| step.moved || step.created_by_kind == CARRIER);
            // Theo lúc xảy ra: tin tới muộn vẫn nằm đúng chỗ của nó.
            steps.sort_by_key(|step| (step.happened_at, step.id));
            found.push(Journey { parcel, steps });
        }
        Ok((order, found))
    }
}
