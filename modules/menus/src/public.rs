//! Dựng menu công khai: hỏi `content` MỘT lần cho mỗi loại (bài, term, chuyên mục con) rồi lọc cây trong bộ nhớ.
//! Không đoán URL website: địa chỉ của bài, chuyên mục, thẻ do `content` ghép theo quy ước của website đang hỏi
//! ([`SiteAddresses`]: tiền tố từng loại, tiền tố ngôn ngữ).

use std::collections::{BTreeMap, HashMap, HashSet};

use autoxide_files::api::{Files, PublicFile};
use autoxide_kernel::db::Queries as _;
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use catalog::api::PageRef;
use content::api::{Content, PublicImage, SiteAddresses, SiteChoice, SiteScope, TermInfo};
use uuid::Uuid;

use crate::appearance::Badge;
use crate::config::canonical_locale;
use crate::entity::Item;
use crate::entity::Menu;
use crate::features::Feature;
use crate::rows::nest;
use crate::rules::{public_not_found, site_invalid, site_not_found};
use crate::scope;
use crate::service::{MenuService, Node, PublicMenu, PublicNode};
use crate::tree::MAX_DEPTH;

/// Bài đang đăng, đủ để vẽ mục: tiêu đề (nhãn dự phòng) và đường dẫn đã ghép.
pub(crate) struct LiveEntry {
    pub title: String,
    pub href: String,
}

/// Chuyên mục / thẻ hiện được ở ngôn ngữ của menu: tên (nhãn dự phòng), đường dẫn đã ghép, loại.
#[derive(Clone)]
pub(crate) struct LiveTerm {
    pub id: Uuid,
    pub name: String,
    pub href: String,
    pub is_category: bool,
}

/// Mọi thứ menu trỏ tới mà người đọc thấy được lúc này.
#[derive(Default)]
pub(crate) struct Live {
    pub entries: HashMap<Uuid, LiveEntry>,
    pub terms: HashMap<Uuid, LiveTerm>,
    /// Chuyên mục con theo chuyên mục cha, cũ trước (chưa cắt theo `auto_children` của từng mục).
    pub children: HashMap<Uuid, Vec<LiveTerm>>,
    /// Trang của `catalog` website đang hiện (`catalog_pages.rs`).
    pub pages: HashMap<PageRef, LiveEntry>,
    /// Lúc sớm nhất một thứ trong menu thôi hiện vì tới giờ.
    pub changes_at: Option<Timestamp>,
    /// Ảnh công khai của các ô nổi bật (địa chỉ, rộng, cao, các cỡ), theo ID file (file không công khai: không có).
    pub images: HashMap<Uuid, PublicFile>,
}

impl Live {
    /// Đích của mục (nếu có) đang hiện.
    fn shows(&self, item: &Item) -> bool {
        // `catalog_id` có mà không đọc được loại, hay `catalog` không trả về: không hiện.
        let page = item.catalog_page().is_some_and(|page| self.pages.contains_key(&page));
        item.entry_id.is_none_or(|id| self.entries.contains_key(&id))
            && item.term_id.is_none_or(|id| self.terms.contains_key(&id))
            && (item.catalog_id.is_none() || page)
    }

    /// Mục và mọi mục trên nó đang hiện.
    fn reaches(&self, item: &Item, items: &[Item]) -> bool {
        let mut next = Some(item);
        for _ in 0..MAX_DEPTH {
            let Some(item) = next else { return true };
            if !self.shows(item) {
                return false;
            }
            next = item.parent_id.and_then(|parent| items.iter().find(|one| one.id == parent));
        }
        true
    }
}

/// Địa chỉ ghép ra đi qua cùng bộ kiểm như link nhập tay; chữ hiển thị qua bộ kiểm chữ chung.
fn live_term(term: TermInfo, addresses: &SiteAddresses) -> Option<LiveTerm> {
    let href = addresses.term(&term);
    crate::link::check(&href).ok()?;
    crate::rules::clean_text(&term.name, crate::rules::LABEL_MAX_LENGTH)?;
    Some(LiveTerm { id: term.id, is_category: term.kind == "category", name: term.name, href })
}

/// Hỏi `content` cho cả menu: bài (một lần), term (một lần), chuyên mục con (một lần, chỉ khi có mục cần).
/// Chỉ thứ người đọc thấy được và cùng ngôn ngữ với menu mới vào kết quả.
///
/// `visible` (website hỏi, M9): chỉ bài / chuyên mục của các nút này (nút website, các nút trên, gốc); `None`: không lọc.
/// `addresses`: cách website đó ghép địa chỉ.
pub(crate) async fn load_live(
    content: &dyn Content,
    tenant: &TenantContext,
    items: &[Item],
    locale: &str,
    visible: Option<&[Uuid]>,
    addresses: &SiteAddresses,
) -> Result<Live, Error> {
    let sees = |unit: Uuid| visible.is_none_or(|units| units.contains(&unit));
    let mut live = Live::default();
    let ids = distinct(items.iter().filter_map(|item| item.entry_id));
    if !ids.is_empty() {
        live.entries = content
            .published_entries(tenant, &ids)
            .await?
            .into_iter()
            // Bài khác ngôn ngữ với menu thì bỏ: nhãn / đường dẫn phải cùng ngôn ngữ người đọc đang xem.
            .filter(|entry| canonical_locale(&entry.locale) == canonical_locale(locale))
            // Bài của nhánh khác (website không thấy) thì bỏ, như bài đã gỡ.
            .filter(|entry| sees(entry.org_id))
            .filter_map(|entry| {
                let href = addresses.entry(&entry);
                crate::link::check(&href).ok()?;
                Some((entry.id, LiveEntry { title: entry.title, href }))
            })
            .collect();
    }
    let ids = distinct(items.iter().filter_map(|item| item.term_id));
    if ids.is_empty() {
        return Ok(live);
    }
    // `terms` chỉ trả term có tên ở ngôn ngữ của menu; term đã xoá hay của khách khác không có trong kết quả.
    live.terms = content
        .terms(tenant, &ids, locale)
        .await?
        .into_iter()
        .filter(|term| sees(term.org_id))
        .filter_map(|term| live_term(term, addresses))
        .map(|term| (term.id, term))
        .collect();
    // Chuyên mục con: chỉ cho mục `auto_children` trỏ tới chuyên mục còn hiện. Hỏi với số lớn nhất; từng mục tự cắt.
    let wanted = items
        .iter()
        .filter_map(|item| {
            let term = live.terms.get(&item.term_id?)?;
            let limit = u32::try_from(item.auto_children?).ok()?;
            term.is_category.then_some((term.id, limit))
        })
        .collect::<Vec<_>>();
    let Some(limit) = wanted.iter().map(|(_, limit)| *limit).max() else {
        return Ok(live);
    };
    let parents = distinct(wanted.iter().map(|(id, _)| *id));
    // `content` lọc theo nút và bỏ chuyên mục chưa có bài đang đăng TRƯỚC khi tính giới hạn: chúng không chiếm chỗ. Mục trỏ
    // thẳng một chuyên mục (ở trên) thì không lọc như vậy: người sửa menu tự chọn nó.
    for child in content.children_of_categories_in(tenant, &parents, locale, limit, visible).await?
    {
        if let Some(parent) = child.parent_id
            && let Some(child) = live_term(child, addresses)
        {
            live.children.entry(parent).or_default().push(child);
        }
    }
    Ok(live)
}

/// Số ID mỗi lần hỏi: giới hạn của `Files::public_files` (menu tối đa 200 mục nên thường một lần).
const FILES_PER_CALL: usize = 200;

/// Ảnh công khai của các ô nổi bật trong `items`. Không ảnh nào, hay không có module `files`: không hỏi.
async fn public_images(
    files: Option<&dyn Files>,
    tenant: &TenantContext,
    items: &[Item],
) -> Result<HashMap<Uuid, PublicFile>, Error> {
    let mut images = HashMap::new();
    let Some(files) = files else { return Ok(images) };
    for chunk in
        distinct(items.iter().filter_map(|item| item.feature_file_id)).chunks(FILES_PER_CALL)
    {
        images.extend(files.public_files(tenant, chunk).await?);
    }
    Ok(images)
}

fn distinct(ids: impl Iterator<Item = Uuid>) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = ids.collect::<HashSet<_>>().into_iter().collect();
    ids.sort_unstable();
    ids
}

/// Dùng cả khi dựng menu công khai: bỏ mục trỏ tới bài / term / hàng hoá không còn, kèm mục con; mục nhóm (không đích) hết con
/// thì bỏ theo (tính SAU khi đã bỏ con, nên nhóm chỉ còn con đã bị bỏ cũng mất); badge ngoài hạn tại `now` thì không
/// trả. Mục chuyên mục có `auto_children` thì nối thêm chuyên mục con của nó vào cuối các mục con tay.
pub(crate) fn publish(nodes: Vec<Node>, live: &Live, now: Timestamp) -> Vec<PublicNode> {
    publish_level(nodes, live, now, 1)
}

fn publish_level(nodes: Vec<Node>, live: &Live, now: Timestamp, level: usize) -> Vec<PublicNode> {
    nodes
        .into_iter()
        .filter(|node| live.shows(&node.item))
        // Kiểm lại địa chỉ khi đọc ra: dữ liệu vào bằng đường khác (nhập, sửa tay) cũng không ra website được.
        .filter(|node| node.item.url.as_deref().is_none_or(|url| crate::link::check(url).is_ok()))
        .filter_map(|node| {
            let catalog = node.item.catalog_page();
            let page = catalog.and_then(|page| live.pages.get(&page));
            let entry = node.item.entry_id.and_then(|id| live.entries.get(&id)).or(page);
            let term = node.item.term_id.and_then(|id| live.terms.get(&id));
            // Nhãn trống ở mục bài / term: lấy tiêu đề bài hay tên term đang hiện.
            let fallback = entry.map(|e| &e.title).or_else(|| term.map(|t| &t.name));
            let label = match fallback {
                Some(text) if node.item.label.trim().is_empty() => text.clone(),
                _ => node.item.label.clone(),
            };
            // Nhãn rỗng / có ký tự điều khiển / vô hình (dữ liệu vào bằng đường khác) thì không ra website.
            crate::rules::clean_text(&label, crate::rules::LABEL_MAX_LENGTH)?;
            let href = entry
                .map(|e| e.href.clone())
                .or_else(|| term.map(|t| t.href.clone()))
                .or_else(|| node.item.url.clone());
            let heading = node.item.is_heading();
            let mut children = publish_level(node.children, live, now, level + 1);
            // Mục con tự liệt kê tính là một cấp: mục đã ở cấp cuối thì không thêm.
            if let (Some(term), Some(limit)) = (term, node.item.auto_children)
                && term.is_category
                && level < MAX_DEPTH
            {
                let have: HashSet<Uuid> = children.iter().filter_map(|c| c.term_id).collect();
                let limit = usize::try_from(limit).unwrap_or(0);
                let automatic = live
                    .children
                    .get(&term.id)
                    .into_iter()
                    .flatten()
                    // Cắt theo `auto_children` của CHÍNH mục này trước, rồi mới bỏ con đã có tay: kết quả
                    // không phụ thuộc mục khác trong menu hỏi nhiều hơn.
                    .take(limit)
                    .filter(|child| !have.contains(&child.id));
                children.extend(automatic.map(auto_node));
            }
            if heading && children.is_empty() {
                return None;
            }
            // Kiểm lại giá trị từ danh sách cố định khi đọc ra (như link): dữ liệu lạ thì coi như không có.
            let feature = Feature::of(&node.item).and_then(Feature::publishable);
            let feature_image = feature
                .as_ref()
                .and_then(|feature| live.images.get(&feature.image_file_id?).cloned())
                .map(PublicImage::from);
            let badge = Badge::of(&node.item)
                .filter(|badge| {
                    crate::rules::clean_text(&badge.text, crate::appearance::BADGE_TEXT_MAX_LENGTH)
                        .is_some()
                })
                .filter(|badge| crate::appearance::BADGE_TONES.contains(&badge.tone.as_str()))
                .filter(|badge| badge.is_active(now));
            let icon = node.item.icon.filter(|v| crate::appearance::ICONS.contains(&v.as_str()));
            let highlight =
                node.item.highlight.filter(|v| crate::appearance::HIGHLIGHTS.contains(&v.as_str()));
            Some(PublicNode {
                label,
                href,
                entry_id: node.item.entry_id,
                term_id: node.item.term_id,
                catalog,
                icon,
                highlight,
                badge,
                feature,
                feature_image,
                children,
            })
        })
        .collect()
}

/// Mục con tự liệt kê: chỉ nhãn, đường dẫn, id term; không cách vẽ, không mục con.
fn auto_node(term: &LiveTerm) -> PublicNode {
    PublicNode {
        label: term.name.clone(),
        href: Some(term.href.clone()),
        entry_id: None,
        term_id: Some(term.id),
        catalog: None,
        icon: None,
        highlight: None,
        badge: None,
        feature: None,
        feature_image: None,
        children: Vec::new(),
    }
}

// `impl MenuService` ở file khác file khai struct (Rust cho phép nhiều khối `impl` trong cùng crate): dựng menu công
// khai nằm cạnh phần lọc mục của nó.
impl MenuService {
    /// Khoá các website dùng menu của từng nút trong `menus`, trừ nút gốc: website của chính nút đó, không có thì các website ở dưới nó.
    async fn sites_of(
        &self,
        tenant: &TenantContext,
        menus: &[Menu],
    ) -> Result<HashMap<Uuid, Vec<String>>, Error> {
        let root = scope::root(tenant);
        let units: HashSet<Uuid> =
            menus.iter().map(|menu| menu.org_id).filter(|unit| *unit != root).collect();
        let mut found: HashMap<Uuid, Vec<String>> = HashMap::new();
        if units.is_empty() {
            return Ok(found);
        }
        let websites = self.content.websites(tenant).await?;
        let keyed = || websites.iter().filter_map(|site| Some((site.key.as_ref()?, site.org_id)));
        for (key, unit) in keyed().filter(|(_, unit)| units.contains(unit)) {
            found.entry(unit).or_default().push(key.clone());
        }
        let rest: Vec<Uuid> = units.into_iter().filter(|unit| !found.contains_key(unit)).collect();
        if !rest.is_empty() {
            for (key, _) in keyed() {
                let site = self.content.site(tenant, SiteChoice::Key(key)).await?;
                let SiteScope::Units(site) = site else { continue };
                for unit in rest.iter().filter(|unit| site.units.contains(unit)) {
                    found.entry(*unit).or_default().push(key.clone());
                }
            }
        }
        Ok(found)
    }

    /// ID các mục mà website đang hiện, trong các menu `menus` với mục của chúng (`items`, theo menu). Cùng phép tính với
    /// [`public_menu`](Self::public_menu). Menu của nút gốc xét ở website của cả khách; menu của một nút khác xét ở các website dùng nó, hiện ở một
    /// nơi là hiện. Mỗi (nơi, ngôn ngữ) hỏi `content`, `catalog` một lần, bao nhiêu menu cũng vậy.
    pub(crate) async fn shown_now(
        &self,
        tenant: &TenantContext,
        menus: &[Menu],
        items: &HashMap<Uuid, Vec<Item>>,
    ) -> Result<HashSet<Uuid>, Error> {
        let sites = self.sites_of(tenant, menus).await?;
        // `None`: website của cả khách.
        let mut places: BTreeMap<(Option<&str>, &str), Vec<&Menu>> = BTreeMap::new();
        for menu in menus {
            let own = sites.get(&menu.org_id).map(Vec::as_slice).unwrap_or_default();
            let own = own.iter().map(|site| Some(site.as_str()));
            // Nút chưa có website nào: như ở website của cả khách.
            let anywhere = own.len() == 0;
            for site in own.chain(anywhere.then_some(None)) {
                places.entry((site, &menu.locale)).or_default().push(menu);
            }
        }
        let of = |menu: &Menu| items.get(&menu.id).map(Vec::as_slice).unwrap_or_default();
        let mut shown = HashSet::new();
        for ((site, locale), menus) in places {
            let site = site.map_or(SiteChoice::Tenant, SiteChoice::Key);
            let (units, addresses) = match self.content.site(tenant, site).await? {
                SiteScope::Units(site) => (Some(site.units), site.addresses),
                SiteScope::Tenant(addresses) => (None, addresses),
                SiteScope::Unknown => continue,
            };
            let all: Vec<Item> = menus.iter().flat_map(|menu| of(menu)).cloned().collect();
            let content = self.content.as_ref();
            let mut live =
                load_live(content, tenant, &all, locale, units.as_deref(), &addresses).await?;
            self.load_catalog(&mut live, tenant, site, &all, locale).await?;
            for menu in menus {
                let items = of(menu);
                let on: Vec<&Item> =
                    items.iter().filter(|item| live.reaches(item, items)).collect();
                // Mục nhóm chỉ hiện khi dưới nó còn một mục có đích đang hiện.
                let mut kept: HashSet<Uuid> =
                    on.iter().filter(|item| !item.is_heading()).map(|item| item.id).collect();
                for _ in 0..MAX_DEPTH {
                    let above: Vec<Uuid> = on
                        .iter()
                        .filter(|item| kept.contains(&item.id))
                        .filter_map(|item| item.parent_id)
                        .collect();
                    kept.extend(above);
                }
                shown.extend(kept);
            }
        }
        Ok(shown)
    }

    /// Menu công khai cho website: chỉ những mục còn hợp lệ. Mục trỏ tới bài viết / trang đã bị xoá thì bỏ, kèm cả
    /// các mục con (như mục cha bị xoá). Thiếu menu ở `locale` thì rơi về ngôn ngữ mặc định; không có cả hai:
    /// `menus.public_menu_not_found`.
    ///
    /// Website (`site`, M9): menu của nút website, không có thì của nút trên gần nhất (gốc cuối cùng), không bao giờ của
    /// nhánh khác; mục trỏ tới bài / chuyên mục website không thấy (nhánh khác) bị bỏ. Không gửi `site` và tên miền của
    /// request không gắn nút nào: menu của nút gốc (dùng chung cả khách, như trước M9), mục không lọc theo nhánh (như `content`: không `site` là cả khách).
    /// Khoá website sai dạng (cả rỗng): 400 `menus.site_invalid`; khoá lạ: 404 `menus.site_not_found`.
    pub(crate) async fn public_menu(
        &self,
        tenant: &TenantContext,
        site: SiteChoice<'_>,
        location: &str,
        locale: Option<&str>,
    ) -> Result<PublicMenu, Error> {
        let read = tenant.db().read();
        // Website: tra TRƯỚC bộ nhớ đệm và khoá cache theo chuỗi nút đã tra (không theo khoá thô), để đổi
        // `content.sites` hay đổi cây tổ chức có hiệu lực ngay, không trả menu của nhánh cũ tới hết TTL. Cài đặt có cache
        // của core; tra cây là một câu theo index.
        let (site, name) = match site {
            SiteChoice::Key(key) if !is_site_key(key.trim()) => return Err(site_invalid()),
            SiteChoice::Key(key) => (SiteChoice::Key(key.trim()), key.trim()),
            SiteChoice::Domain { domain, .. } => (site, domain),
            SiteChoice::Tenant => (site, ""),
        };
        let (units, addresses, website) = match self.content.site(tenant, site).await? {
            SiteScope::Units(site) => (Some(site.units), site.addresses, site.key),
            SiteScope::Tenant(addresses) => (None, addresses, None),
            SiteScope::Unknown => return Err(site_not_found(name)),
        };
        // Thử ngôn ngữ hỏi trước; thiếu, hay website không phục vụ, thì rơi về ngôn ngữ mặc định của website (không khai thì của
        // khách). `locale` trả ra là của menu thực trả.
        let locales = self.locales.for_tenant(tenant).await?.on_site(&addresses);
        let asked = locale.unwrap_or(locales.default_locale());
        // Khoá cache theo các ngôn ngữ ỨNG VIÊN (ngôn ngữ hỏi còn được phép, rồi ngôn ngữ mặc định), không theo ngôn ngữ
        // hỏi: gỡ một ngôn ngữ hay đổi ngôn ngữ mặc định là đổi khoá, nên không trả bản cũ tới hết TTL. Kết quả chỉ phụ
        // thuộc danh sách này (cùng vị trí và chuỗi nút) nên ngôn ngữ lạ dùng chung khoá của mặc định.
        let candidates = locales.candidates(asked);
        let language_key = candidates.join(",");
        let chain = match &units {
            Some(units) => units.clone(),
            None => vec![scope::root(tenant)],
        };
        // `site:` + chuỗi nút (không `site` thì không có phần này, không trùng với website nào), rồi cách ghép địa chỉ: hai
        // website cùng nút có thể khác tiền tố, và đổi tiền tố phải có hiệu lực ngay.
        let nodes = units.as_ref().map(|units| {
            format!("site:{}", units.iter().map(Uuid::to_string).collect::<Vec<_>>().join(","))
        });
        // Kèm khoá website: tiền tố của `catalog` đặt theo khoá (`catalog.sites`), mà hai website có thể cùng nút và cùng cách ghép địa chỉ
        // của `content`.
        let site_key = format!(
            "{} {} {}",
            nodes.unwrap_or_default(),
            website.unwrap_or_default(),
            addresses.cache_key()
        );
        let now = Timestamp::now();
        // Bản đã cất mà một badge vừa bật / tắt thì dựng lại, không chờ hết TTL.
        if let Some(hit) = self
            .cache
            .get(tenant.id(), &site_key, location, &language_key)
            .filter(|hit| hit.changes_at.is_none_or(|at| at > now))
        {
            return Ok(hit);
        }
        // Lấy số lần ghi TRƯỚC khi dựng: ghi chen giữa thì kết quả dựng dở không được cất.
        let generation = self.cache.generation(tenant.id());
        // Một câu cho mọi (nút, ngôn ngữ) ứng viên — unique `(tenant_id, org_id, location, locale)` phục vụ; chọn nút
        // gần nhất, trong một nút thì ngôn ngữ hỏi trước ngôn ngữ mặc định.
        let found = read
            .find::<Menu>()
            .filter(Menu::LOCATION.eq(location.to_owned()))
            .filter(Menu::ORG_ID.is_in(chain.clone()))
            .filter(Menu::LOCALE.is_in(candidates.clone()))
            .all()
            .await?
            .into_iter()
            .filter_map(|menu| {
                let unit = chain.iter().position(|org| *org == menu.org_id)?;
                let language = candidates.iter().position(|locale| *locale == menu.locale)?;
                Some(((unit, language), menu))
            })
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, menu)| menu);
        let menu = found.ok_or_else(|| public_not_found(location, &canonical_locale(asked)))?;
        let items =
            read.find::<Item>().filter(Item::MENU_ID.eq(menu.id)).order_asc(Item::ID).all().await?;
        let content = self.content.as_ref();
        let mut live =
            load_live(content, tenant, &items, &menu.locale, units.as_deref(), &addresses).await?;
        self.load_catalog(&mut live, tenant, site, &items, &menu.locale).await?;
        live.images = public_images(self.files.as_deref(), tenant, &items).await?;
        // Chỉ mục đang hiện: hạn cache ai cũng đọc được, không được nói giờ của một mục đang bị giấu. Mục hiện lại thì event xoá bản này.
        let shown = items.iter().filter(|item| live.reaches(item, &items));
        let badges = shown.filter_map(|item| Badge::of(item)?.next_change(now));
        let changes_at = badges.chain(live.changes_at).min();
        let built = PublicMenu {
            location: menu.location,
            locale: menu.locale,
            items: publish(nest(items), &live, now),
            changes_at,
        };
        self.cache.put(tenant.id(), &site_key, location, &language_key, generation, &built);
        Ok(built)
    }
}

/// Khoá website như `content.sites` cho phép: chữ thường a-z, số, `-` (không ở đầu / cuối), tối đa 40 ký tự.
fn is_site_key(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && !key.starts_with('-')
        && !key.ends_with('-')
        && key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
