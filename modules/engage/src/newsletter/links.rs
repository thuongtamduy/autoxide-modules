//! Link trong thư đã gửi (huỷ nhận, trang lựa chọn, xác nhận) sau khi khách gửi nó tách nhánh hay gộp vào khách khác.
//!
//! Thư nằm trong hộp thư nhiều năm, và lời từ chối phải tới được nơi dữ liệu đang ở (NĐ 91/2020/NĐ-CP Điều 13 khoản 4). Token nêu khách
//! đã gửi; core biết dữ liệu của khách đó đã đi đâu (`TenantDirectory::link_tenants`). Mỗi thư, mỗi đăng ký chỉ nằm ở MỘT khách, và
//! phần thô của token là 256 bit ngẫu nhiên: khách nào có băm của nó thì đúng là khách đó, không cần tin ID ghi trong link.

use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::secret::sha256;
use autoxide_kernel::tenancy::{LinkTenants, OrgTree, TenantContext, root_of};
use autoxide_kernel::time::Timestamp;

use super::entity::{Delivery, Subscription};
use super::service::{LINK, NewsletterService};

/// Khách `tenant` có thư hay đăng ký chờ xác nhận mang phần thô `raw` không.
async fn holds(tenant: &TenantContext, raw: &str) -> Result<bool, Error> {
    let read = tenant.db().read_latest();
    let hash = Some(sha256(raw));
    let mail = read.find::<Delivery>().filter(Delivery::TOKEN_HASH.eq(hash.clone()));
    if mail.exists().await? {
        return Ok(true);
    }
    read.find::<Subscription>().filter(Subscription::CONFIRM_HASH.eq(hash)).exists().await
}

/// Khách đầu tiên trong `link` có dữ liệu của nó.
async fn holder(link: &mut LinkTenants<'_>) -> Result<Option<TenantContext>, Error> {
    while let Some(tenant) = link.next().await? {
        if holds(&tenant, link.raw()).await? {
            return Ok(Some(tenant));
        }
    }
    Ok(None)
}

impl NewsletterService {
    /// Khách đang giữ dữ liệu của link, và phần thô của token. `None`: không đâu có — bên gọi trả lời như token sai. Có khách không
    /// phục vụ lúc này nên chưa hỏi được: lỗi (503, 403) để hộp thư hay website thử lại, không coi là token sai.
    pub(super) async fn open_link<'t>(
        &self,
        request: Option<&TenantContext>,
        token: &'t str,
    ) -> Result<Option<(TenantContext, &'t str)>, Error> {
        let Some(mut link) = self.directory.link_tenants(&LINK, request, token)? else {
            return Ok(None);
        };
        let raw = link.raw();
        if let Some(tenant) = holder(&mut link).await? {
            return Ok(Some((tenant, raw)));
        }
        // Trang của khách ĐÃ GỬI thư (trang lựa chọn, xác nhận nằm ở website của họ): core chỉ cho trang trên một tên miền chạm khách
        // của chính nó, nên dữ liệu đã sang khách khác thì phải hỏi lại không kèm trang. Chỉ cho trang của khách ghi trong token.
        if request.is_some_and(|request| request.id() == link.issued_by())
            && let Some(mut link) = self.directory.link_tenants(&LINK, None, token)?
        {
            if let Some(tenant) = holder(&mut link).await? {
                return Ok(Some((tenant, raw)));
            }
            link.ensure_complete()?;
        }
        link.ensure_complete()?;
        Ok(None)
    }

    /// Các khách khác `here` mà lời từ chối MỌI bản tin gửi từ link `token` cũng phải tới: khách đã gửi thư đó, và các khách có dữ
    /// liệu của nó lúc gửi thư (`sent_at`). Khách tách ra TRƯỚC khi thư được gửi thì không liên quan tới người gửi thư. Kèm lỗi khi có khách
    /// chưa hỏi được: bên gọi ghi hết các khách hỏi được rồi mới trả lỗi, để một khách bị ngừng không chặn lời từ chối ở khách khác.
    /// Mỗi khách kèm: nó có phải người gửi thư đó không. Người gửi đã gộp vào khách khác thì khách nhận nó là người gửi: chỉ gộp mới đưa
    /// nút gốc của người gửi sang khách khác.
    pub(super) async fn also_sender(
        &self,
        here: &TenantContext,
        token: &str,
        sent_at: Timestamp,
    ) -> (Vec<(TenantContext, bool)>, Result<(), Error>) {
        let mut others = Vec::new();
        let link = match self.directory.link_tenants(&LINK, None, token) {
            Ok(Some(link)) => link,
            Ok(None) => return (others, Ok(())),
            Err(error) => return (others, Err(error)),
        };
        let sender = link.issued_by();
        let mut link = link.issued_at(sent_at);
        loop {
            match link.next().await {
                Ok(Some(tenant)) if tenant.id() == here.id() => {}
                Ok(Some(tenant)) => {
                    let read = tenant.db().read_latest();
                    match OrgTree::contains(&read, tenant.id(), root_of(sender)).await {
                        Ok(sent) => others.push((tenant, sent)),
                        Err(error) => return (others, Err(error)),
                    }
                }
                Ok(None) => return (others, link.ensure_complete()),
                Err(error) => return (others, Err(error)),
            }
        }
    }
}
