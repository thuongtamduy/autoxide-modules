//! Giỏ hàng: chỉ biến thể và số lượng. Tên, giá, còn hàng hay không hỏi lại mỗi lần xem, nên giỏ không bao giờ mang giá cũ, và không ai gửi giá vào được.
//!
//! Hai loại giỏ: của tài khoản đang đăng nhập, và của khách vãng lai mở bằng một khoá ngẫu nhiên 256 bit máy chủ cấp (database chỉ giữ băm). Đăng nhập xong thì
//! website gọi gộp: dòng trùng cộng số lượng, giỏ vãng lai mất, nên gọi hai lần không cộng hai lần.

use autoxide_kernel::access::Principal;
use autoxide_kernel::currency::Currency;
use autoxide_kernel::db::{Cond, Queries as _, TenantKey, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::{random_token, sha256};
use autoxide_kernel::tenancy::{RequestDomain, TenantContext};
use autoxide_kernel::time::{Duration, Timestamp};
use content::api::{SiteChoice, SiteScope};
use modules_common::{caller::own_session, scope};
use uuid::Uuid;

use crate::entity::{Cart, CartLine};
use crate::errors::site_not_found;
use crate::pricing::{LINES_MAX, Place, PricedLine, QUANTITY_MAX};
use crate::service::{OrderService, next_version};
use crate::text;
use crate::totals::{self, Rules, Totals};
use crate::{law, settings};

/// Giỏ không đụng tới chừng này thì xoá.
pub(crate) const GUEST_CART: Duration = Duration::from_days(30);
pub(crate) const OWN_CART: Duration = Duration::from_days(180);

/// Giỏ của ai.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Owner {
    Account(Uuid),
    /// Băm của khoá phiên.
    Session(String),
}

impl Owner {
    /// Tên để đếm số lần của riêng người mua này; không đọc ngược ra khoá giỏ được.
    pub(crate) fn name(&self) -> String {
        match self {
            Owner::Account(user) => format!("user:{user}"),
            Owner::Session(hash) => format!("cart:{hash}"),
        }
    }
}

/// Người mua của request này: tài khoản đang đăng nhập, không thì khoá giỏ gửi kèm. `None`: chưa có giỏ nào.
///
/// Phiên đăng nhập của chính họ mới tính là tài khoản: API key của máy chủ website gọi hộ mọi người thì dùng khoá giỏ, như khách vãng lai.
pub(crate) fn owner(principal: Option<&Principal>, key: Option<&str>) -> Option<Owner> {
    match principal.and_then(own_session) {
        Some(user) => Some(Owner::Account(user)),
        None => key.map(|key| Owner::Session(sha256(key))),
    }
}

/// Giỏ như người mua thấy lúc này.
#[derive(Debug, Clone)]
pub(crate) struct CartView {
    pub currency: Currency,
    pub lines: Vec<PricedLine>,
    /// Tiền của các dòng mua được, chưa có phí giao và giảm giá; `None`: không dòng nào mua được.
    pub totals: Option<Totals>,
}

/// Người mua là ai với cửa hàng: ID khách, bảng giá của nhóm.
#[derive(Debug, Clone, Default)]
pub(crate) struct Buyer {
    pub customer: Option<customers::api::Customer>,
    /// Tài khoản của người mua; có thể chưa có hồ sơ khách.
    pub user_id: Option<Uuid>,
}

impl Buyer {
    pub(crate) fn price_list(&self) -> Option<Uuid> {
        self.customer.as_ref()?.price_list_id()
    }

    /// Bảng giá đó dùng được cho hàng thuộc các nhóm này. Giá hạng hội viên là khuyến mại, nên rượu, thuốc lá… thì ai cũng trả giá chung.
    pub(crate) fn has_own_price(&self, groups: &[String]) -> bool {
        self.customer.as_ref().is_some_and(|customer| customer.price_list_for(groups).is_some())
    }

    /// Bảng giá đó là quyền lợi của hạng hội viên.
    pub(crate) fn has_reward_prices(&self) -> bool {
        self.customer.as_ref().is_some_and(|customer| customer.reward_price_list_id().is_some())
    }
}

fn not_here(variant_id: Uuid) -> Error {
    Error::not_found(
        "orders.variant_not_found",
        "There is no product variant `{id}` on this website.",
    )
    .with_param("id", variant_id)
}

fn check_quantity(quantity: i64, min: i64) -> Result<(), Error> {
    let mut problems = Vec::new();
    text::range("quantity", quantity, min, QUANTITY_MAX, &mut problems);
    text::finish(problems)
}

/// Giỏ `owner` ở nút `org`, đã khoá.
async fn locked(transaction: &TenantTx, owner: &Owner, org: Uuid) -> Result<Option<Cart>, Error> {
    let find = transaction.find::<Cart>().filter(Cart::ORG_ID.eq(org));
    let find = match owner {
        Owner::Account(user) => find.filter(Cart::USER_ID.eq(Some(*user))),
        Owner::Session(hash) => find.filter(Cart::KEY_HASH.eq(Some(hash.clone()))),
    };
    find.for_update().one().await
}

impl OrderService {
    /// Nơi bán của website mà request này mở.
    pub(crate) async fn place(
        &self,
        tenant: &TenantContext,
        site: Option<&str>,
        domain: &RequestDomain,
    ) -> Result<Place, Error> {
        match self.content.site(tenant, SiteChoice::of(site, domain)).await? {
            SiteScope::Tenant(_) => Ok(Place { org_id: scope::root(tenant), units: None }),
            SiteScope::Units(site) => Ok(Place { org_id: site.org_id, units: Some(site.units) }),
            SiteScope::Unknown => Err(site_not_found()),
        }
    }

    pub(crate) async fn buyer_of(
        &self,
        tenant: &TenantContext,
        owner: Option<&Owner>,
    ) -> Result<Buyer, Error> {
        let Some(Owner::Account(user)) = owner else { return Ok(Buyer::default()) };
        let customer = self.customers.by_account(tenant, *user).await?;
        Ok(Buyer { customer, user_id: Some(*user) })
    }

    /// Dòng của giỏ, theo thứ tự thêm vào.
    pub(crate) async fn cart_lines(
        &self,
        tenant: &TenantContext,
        place: &Place,
        owner: Option<&Owner>,
    ) -> Result<(Option<Cart>, Vec<CartLine>), Error> {
        let Some(owner) = owner else { return Ok((None, Vec::new())) };
        let read = tenant.db().read_latest();
        let find = read.find::<Cart>().filter(Cart::ORG_ID.eq(place.org_id));
        let find = match owner {
            Owner::Account(user) => find.filter(Cart::USER_ID.eq(Some(*user))),
            Owner::Session(hash) => find.filter(Cart::KEY_HASH.eq(Some(hash.clone()))),
        };
        let Some(cart) = find.one().await? else { return Ok((None, Vec::new())) };
        let find = read.find::<CartLine>().filter(CartLine::CART_ID.eq(cart.id));
        let lines = find.order_asc(CartLine::ID).all().await?;
        Ok((Some(cart), lines))
    }

    pub(crate) async fn view_cart(
        &self,
        tenant: &TenantContext,
        place: &Place,
        owner: Option<&Owner>,
        locale: Option<&str>,
    ) -> Result<CartView, Error> {
        let currency = self.catalog.currency(tenant).await?;
        let (_, lines) = self.cart_lines(tenant, place, owner).await?;
        if lines.is_empty() {
            return Ok(CartView { currency, lines: Vec::new(), totals: None });
        }
        let buyer = self.buyer_of(tenant, owner).await?;
        let wanted: Vec<(Uuid, i64)> =
            lines.iter().map(|line| (line.variant_id, line.quantity)).collect();
        let mut lines = self.price(tenant, place, currency, &buyer, locale, &wanted).await?;
        self.look_at_stock(tenant, place, &mut lines).await?;
        let shop = settings::shop(&tenant.db().read_latest(), tenant, place.org_id).await?;
        let rules = Rules { day: law::today(Timestamp::now()), method: shop.tax_method };
        let good: Vec<_> =
            lines.iter().filter(|line| line.obstacle.is_none()).map(PricedLine::draft).collect();
        let totals = match good.is_empty() {
            true => None,
            false => Some(totals::total(currency, &good, None, &[], rules)?),
        };
        Ok(CartView { currency, lines, totals })
    }

    /// Lệnh thêm hàng của `owner` có phải tạo giỏ vãng lai mới không.
    pub(crate) async fn needs_new_cart(
        &self,
        tenant: &TenantContext,
        place: &Place,
        owner: Option<&Owner>,
    ) -> Result<bool, Error> {
        match owner {
            Some(Owner::Account(_)) => Ok(false),
            Some(Owner::Session(_)) => Ok(self.cart_lines(tenant, place, owner).await?.0.is_none()),
            None => Ok(true),
        }
    }

    /// Đặt số lượng của một biến thể, hay thêm `add` vào số đang có. Số lượng 0: bỏ dòng. Khách vãng lai chưa có giỏ thì được cấp khoá mới, trả về MỘT lần.
    pub(crate) async fn change_cart(
        &self,
        tenant: &TenantContext,
        place: &Place,
        owner: Option<&Owner>,
        variant_id: Uuid,
        quantity: i64,
        add: bool,
    ) -> Result<Option<String>, Error> {
        check_quantity(quantity, i64::from(add))?;
        if quantity > 0 {
            let found = self.catalog.variants(tenant, &[variant_id], None).await?;
            let shown = found.first().is_some_and(|info| {
                info.sellable
                    && !info.restricted
                    && place.units.as_ref().is_none_or(|units| units.contains(&info.org_id))
            });
            if !shown {
                return Err(not_here(variant_id));
            }
        }
        // Khoá gửi lên mà không có giỏ nào (đã hết hạn, đã gộp): cấp khoá mới, không nhận khoá do client đặt.
        let new_key = match self.needs_new_cart(tenant, place, owner).await? {
            false => None,
            true if quantity == 0 => return Ok(None),
            true => Some(random_token(32)?),
        };
        let owner = match (&new_key, owner) {
            (Some(key), _) => Owner::Session(sha256(key)),
            (None, Some(owner)) => owner.clone(),
            (None, None) => return Ok(None),
        };
        let owner = &owner;
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            let cart = open(&transaction, tenant, owner, place.org_id).await?;
            let find = transaction.find::<CartLine>().filter(CartLine::CART_ID.eq(cart.id));
            let lines = find.all().await?;
            let before = lines.iter().find(|line| line.variant_id == variant_id);
            let had = before.map_or(0, |line| line.quantity);
            let after = if add { had + quantity } else { quantity };
            check_quantity(after, 0)?;
            put(&transaction, &cart, before, variant_id, after, lines.len()).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await?;
        Ok(new_key)
    }

    /// Dồn giỏ vãng lai mang khoá `key` vào giỏ của tài khoản `user`. Giỏ đó không còn: không làm gì. Dòng dồn vào mà quá mức thì lấy tới mức.
    pub(crate) async fn merge_cart(
        &self,
        tenant: &TenantContext,
        place: &Place,
        user: Uuid,
        key: &str,
    ) -> Result<(), Error> {
        let guest = &Owner::Session(sha256(key));
        let own = &Owner::Account(user);
        let work = move || async move {
            let transaction = tenant.db().begin_write().await?;
            // Giỏ vãng lai trước, giỏ tài khoản sau: thứ tự khoá cố định, và lần gộp thứ hai dừng ngay ở đây.
            let Some(from) = locked(&transaction, guest, place.org_id).await? else {
                return Ok(());
            };
            let cart = open(&transaction, tenant, own, place.org_id).await?;
            let find = transaction.find::<CartLine>().filter(CartLine::CART_ID.eq(from.id));
            let moving = find.order_asc(CartLine::ID).all().await?;
            let find = transaction.find::<CartLine>().filter(CartLine::CART_ID.eq(cart.id));
            let lines = find.all().await?;
            let mut count = lines.len();
            for line in moving {
                let before = lines.iter().find(|own| own.variant_id == line.variant_id);
                if before.is_none() && count >= LINES_MAX {
                    break;
                }
                let had = before.map_or(0, |line| line.quantity);
                let after = (had + line.quantity).min(QUANTITY_MAX);
                put(&transaction, &cart, before, line.variant_id, after, count).await?;
                count += usize::from(before.is_none());
            }
            drop_cart(&transaction, from.id).await?;
            transaction.commit().await
        };
        tenant.db().write_with_retry(work).await
    }

    /// Xoá các giỏ lâu không đụng tới.
    pub(crate) async fn forget_old_carts(&self, tenant: &TenantContext) -> Result<(), Error> {
        let now = Timestamp::now();
        loop {
            let read = tenant.db().read_latest();
            let find = read.find::<Cart>().filter(Cart::UPDATED_AT.lt(now - GUEST_CART));
            let guest =
                Cond::any().with(Cart::USER_ID.is_null()).with(Cart::UPDATED_AT.lt(now - OWN_CART));
            let old = find.filter(guest).order_asc(Cart::UPDATED_AT).limit(200).all().await?;
            if old.is_empty() {
                return Ok(());
            }
            let transaction = tenant.db().begin_write().await?;
            for cart in &old {
                drop_cart(&transaction, cart.id).await?;
            }
            transaction.commit().await?;
        }
    }
}

/// Giỏ của `owner`, đã khoá; chưa có thì tạo. Hai lệnh đầu tiên cùng lúc: khoá duy nhất bắt lệnh sau chờ, rồi nó đọc giỏ vừa tạo.
async fn open(
    transaction: &TenantTx,
    tenant: &TenantContext,
    owner: &Owner,
    org: Uuid,
) -> Result<Cart, Error> {
    if let Some(cart) = locked(transaction, owner, org).await? {
        return Ok(cart);
    }
    let now = Timestamp::now();
    let (user_id, key_hash) = match owner {
        Owner::Account(user) => (Some(*user), None),
        Owner::Session(hash) => (None, Some(hash.clone())),
    };
    let cart = Cart {
        id: Uuid::now_v7(),
        tenant_id: TenantKey::new(tenant.id()),
        org_id: org,
        user_id,
        key_hash,
        created_at: now,
        updated_at: now,
    };
    let insert = transaction.insert(cart.clone());
    let made = match owner {
        Owner::Account(_) => {
            let target = [Cart::TENANT_ID.key(), Cart::USER_ID.key(), Cart::ORG_ID.key()];
            insert.on_conflict_do_nothing(target).exec().await?
        }
        Owner::Session(_) => {
            let target = [Cart::TENANT_ID.key(), Cart::KEY_HASH.key()];
            insert.on_conflict_do_nothing(target).exec().await?
        }
    };
    if made == 1 {
        return Ok(cart);
    }
    // Khoá giỏ đã dùng ở website khác thì không tìm thấy ở nút này: coi như khoá sai.
    locked(transaction, owner, org).await?.ok_or_else(site_not_found)
}

/// Ghi số lượng mới của một dòng; 0: bỏ dòng.
async fn put(
    transaction: &TenantTx,
    cart: &Cart,
    before: Option<&CartLine>,
    variant_id: Uuid,
    quantity: i64,
    count: usize,
) -> Result<(), Error> {
    match before {
        Some(line) if quantity == 0 => {
            transaction.delete::<CartLine>().filter(CartLine::ID.eq(line.id)).exec().await?;
        }
        Some(line) => {
            let update = transaction.update::<CartLine>().set(CartLine::QUANTITY, quantity);
            update.filter(CartLine::ID.eq(line.id)).exec().await?;
        }
        None if quantity == 0 => {}
        None => {
            if count >= LINES_MAX {
                return Err(Error::conflict(
                    "orders.cart_full",
                    "A cart has at most {max} different products.",
                )
                .with_param("max", LINES_MAX));
            }
            let line = CartLine {
                id: Uuid::now_v7(),
                tenant_id: cart.tenant_id,
                cart_id: cart.id,
                variant_id,
                quantity,
            };
            transaction.insert(line).exec().await?;
        }
    }
    let update = transaction.update::<Cart>().set(Cart::UPDATED_AT, next_version(cart.updated_at));
    update.filter(Cart::ID.eq(cart.id)).exec().await.map(drop)
}

pub(crate) async fn drop_cart(transaction: &TenantTx, id: Uuid) -> Result<(), Error> {
    transaction.delete::<CartLine>().filter(CartLine::CART_ID.eq(id)).exec().await?;
    transaction.delete::<Cart>().filter(Cart::ID.eq(id)).exec().await.map(drop)
}
