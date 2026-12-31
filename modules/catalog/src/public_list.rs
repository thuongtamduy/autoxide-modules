//! Danh sách công khai có thứ tự: mới mở bán, giá, hay khớp chữ tìm nhất. Không đăng nhập, nên mọi câu có trần thời gian và một trang đọc một
//! số dòng có trần.
//!
//! **Một con số cho cả ba việc.** Giá của một sản phẩm trong danh sách là giá của biến thể RẺ NHẤT đạt mọi điều kiện đang lọc (thuộc tính và
//! khoảng giá), ở website này, lúc hỏi. Thứ tự, bộ lọc và `price_from` cùng là số đó: lọc "cỡ L, từ 100 tới 200 nghìn" thì mọi con số hiện ra
//! nằm trong khoảng ấy và trang sắp đúng theo nó.
//!
//! **Con trỏ** giữ giá (hay lúc mở bán) và ID của mục cuối, không giữ giờ. Giá đổi giữa hai trang: trang sau tính theo giá MỚI, nên con số
//! hiện ra luôn đúng; đổi lại, sản phẩm vừa giảm giá xuống dưới chỗ đang xem thì người xem lướt qua mà không gặp nó, sản phẩm vừa tăng lên trên
//! chỗ đó thì gặp lần thứ hai. Sản phẩm không đổi giá thì không bao giờ lặp hay sót.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use autoxide_kernel::db::{Col, Cond, Queries as _, Record, TenantRead, min};
use autoxide_kernel::error::{Error, FieldError};
use autoxide_kernel::pagination::{Order, PageQuery, PageRequest, Pagination};
use autoxide_kernel::tenancy::TenantContext;
use autoxide_kernel::time::Timestamp;
use uuid::Uuid;

use crate::attributes::filter::{self, Picked, TIME_LIMIT};
use crate::entity::{Product, ProductText, ProductTextLine, Variant};
use crate::price_spans::{self, PriceRange, PriceSpan, Shown};
use crate::public::{Listing, PublicFilter, PublicService, View};
use crate::search;
use crate::stock::Shelves;

/// Lúc lọc, một sản phẩm có nhiều biến thể khác giá hiện ra nhiều lần trong index: đọc dư chừng này lần số còn thiếu.
const SPARE: usize = 4;
/// Số lượt đọc tối đa của một trang. Hết lượt mà chưa đủ thì trả trang ngắn kèm con trỏ: người gọi đọc tiếp, không mất gì.
const ROUNDS: usize = 6;
/// Số dòng tối đa mỗi lượt.
const BATCH_MAX: usize = 1_000;

/// Trần thời gian của CẢ request: nhiều câu nối tiếp, trần cho từng câu thì cộng lại vẫn dài.
#[derive(Clone, Copy)]
pub(crate) struct Deadline(Instant);

impl Deadline {
    pub(crate) fn new(limit: Duration) -> Self {
        Deadline(Instant::now() + limit)
    }

    /// Thời gian còn lại; hết thì một mili giây, để câu sau báo `db.query_timeout` như mọi câu quá giờ.
    pub(crate) fn left(self) -> Duration {
        self.0.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))
    }
}

/// Danh sách sắp theo gì.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sort {
    /// Lần đầu mở bán.
    Newest,
    Price,
    /// Khớp chữ tìm nhất (tầng của `TextSearch`), rồi mới tạo trước.
    Relevance,
}

impl Sort {
    fn as_str(self) -> &'static str {
        match self {
            Sort::Newest => "newest",
            Sort::Price => "price",
            Sort::Relevance => "relevance",
        }
    }

    /// Đọc tham số `sort`. Vắng: khớp nhất khi có chữ tìm, không thì mới nhất.
    pub(crate) fn parse(raw: Option<&str>, searching: bool) -> Result<Sort, Error> {
        let problem = match raw {
            None if searching => return Ok(Sort::Relevance),
            None | Some("newest") => return Ok(Sort::Newest),
            Some("price") => return Ok(Sort::Price),
            Some("relevance") if searching => return Ok(Sort::Relevance),
            Some("relevance") => FieldError::new("sort", "not_allowed", "`relevance` needs `q`"),
            Some(_) => {
                FieldError::new("sort", "invalid", "must be `newest`, `price` or `relevance`")
            }
        };
        Err(Error::validation(vec![problem]))
    }
}

/// Chỗ trang trước dừng: (giá hay micro giây lúc mở bán, sản phẩm).
type Position = (i64, Uuid);

/// Trang người gọi hỏi. Con trỏ của core chỉ cho danh sách sắp theo một cột không rỗng của một bảng; giá đọc từ nhiều nhánh index, nên hai thứ
/// tự kia dùng con trỏ riêng, cùng luật: không đổi được `sort`, `order` giữa chừng.
#[derive(Debug, Clone)]
pub(crate) struct Asked {
    pub sort: Sort,
    request: PageRequest,
    after: Option<Position>,
}

impl Asked {
    pub(crate) fn new(sort: Sort, mut query: PageQuery) -> Result<Asked, Error> {
        if sort == Sort::Price && query.order.is_none() {
            query.order = Some("asc".to_owned());
        }
        let cursor = if sort == Sort::Relevance { None } else { query.cursor.take() };
        let first = cursor.is_none();
        let request = PageRequest::try_from(query)?;
        let mut asked = Asked { sort, request, after: None };
        if let Some(cursor) = cursor {
            asked.after = Some(asked.position(&cursor).ok_or_else(wrong_cursor)?);
        }
        if !first && asked.wants_total() {
            // Như core: tổng chỉ có ở trang đầu.
            asked.request = PageRequest::first(asked.request.limit(), asked.request.order());
        }
        Ok(asked)
    }

    pub(crate) fn wants_total(&self) -> bool {
        self.request.wants_total()
    }

    fn limit(&self) -> usize {
        self.request.limit() as usize
    }

    fn descending(&self) -> bool {
        self.request.order() == Order::Desc
    }

    fn prefix(&self) -> String {
        let order = if self.descending() { "desc" } else { "asc" };
        format!("{}.{order}", self.sort.as_str())
    }

    fn cursor(&self, (key, id): Position) -> String {
        format!("{}.{key}.{}", self.prefix(), id.simple())
    }

    fn position(&self, cursor: &str) -> Option<Position> {
        let rest = cursor.strip_prefix(&self.prefix())?.strip_prefix('.')?;
        let (key, id) = rest.split_once('.')?;
        let position = (key.parse().ok()?, Uuid::try_parse(id).ok()?);
        // Lúc mở bán và giá không bao giờ âm. Con trỏ giả mang lúc rất xưa thì PostgreSQL không đọc được.
        if position.0 < 0 {
            return None;
        }
        // Đúng từng chữ như đã phát ra.
        (self.cursor(position) == cursor).then_some(position)
    }

    /// Trang cuối của danh sách rỗng.
    pub(crate) fn nothing(&self) -> Pagination {
        self.pagination(None)
    }

    fn pagination(&self, next: Option<Position>) -> Pagination {
        Pagination::new(self.request.limit(), next.map(|at| self.cursor(at)))
    }
}

/// Điều kiện của một danh sách, đã tra định nghĩa.
pub(crate) struct Narrow<'a> {
    pub shown: Shown<'a>,
    pub filter: &'a PublicFilter,
    pub picked: Vec<Picked>,
    /// Danh mục, thương hiệu.
    pub within: Cond<Product>,
    /// Chữ khớp `filter.q`; không có chữ tìm thì mọi dòng.
    pub matching: Cond<ProductText>,
    /// Đang lọc hàng còn: các kho mà website này lấy được hàng.
    pub stock: Option<Shelves>,
    pub deadline: Deadline,
}

impl Narrow<'_> {
    fn read(&self) -> &TenantRead<'_> {
        self.shown.read
    }

    fn view(&self) -> &View {
        self.shown.view
    }

    fn is_filtered(&self) -> bool {
        !self.picked.is_empty() || !self.filter.prices.is_open() || self.stock.is_some()
    }

    /// Biến thể ở cột `variant` còn hàng, khi đang lọc hàng còn.
    fn held<R: Record>(&self, variant: Col<R, Uuid>) -> Cond<R> {
        self.stock.as_ref().map_or_else(Cond::all, |stock| stock.holding(self.read(), variant))
    }

    /// Biến thể đạt mọi điều kiện, trừ các thuộc tính không ở trong `picked`.
    pub(crate) fn variants<'p>(
        &self,
        picked: impl IntoIterator<Item = &'p Picked>,
    ) -> Cond<Variant> {
        filter::matching(self.read(), picked)
            .with(self.shown.between(&self.filter.prices))
            .with(self.held(Variant::ID))
    }

    /// Sản phẩm của danh sách này.
    pub(crate) fn products<'p>(
        &self,
        picked: impl IntoIterator<Item = &'p Picked>,
    ) -> Cond<Product> {
        let offered = self.view().offered(self.read(), self.matching.clone());
        offered.with(self.within.clone()).with(self.fitting(picked, Product::ID))
    }

    /// Sản phẩm ở cột `product` của bảng `R` có biến thể mua được đạt các thuộc tính `picked` và khoảng giá. Hỏi thẳng bảng giá: dòng giá chỉ có ở
    /// biến thể mua được.
    fn fitting<'p, R: Record>(
        &self,
        picked: impl IntoIterator<Item = &'p Picked>,
        product: Col<R, Uuid>,
    ) -> Cond<R> {
        let picked: Vec<&Picked> = picked.into_iter().collect();
        if picked.is_empty() && self.filter.prices.is_open() && self.stock.is_none() {
            return price_spans::on_offer(self.read(), self.view(), product);
        }
        let spans = self.read().sub(PriceSpan::ID).filter(PriceSpan::WHOLE.eq(false));
        let spans = spans.filter(self.shown.anywhere()).filter(self.shown.variant_sold());
        let spans = spans.filter(self.spans(picked));
        product.exists_in(spans, PriceSpan::PRODUCT_ID)
    }

    /// Dòng giá trong khoảng đang lọc, của biến thể có các thuộc tính `picked`.
    fn spans<'p>(&self, picked: impl IntoIterator<Item = &'p Picked>) -> Cond<PriceSpan> {
        Cond::all()
            .with(self.filter.prices.contains())
            .with(filter::carried(self.read(), picked, PriceSpan::VARIANT_ID))
            .with(self.held(PriceSpan::VARIANT_ID))
    }

    /// Giá thấp nhất và cao nhất của danh sách này khi không lọc theo giá. Hai đầu của index, không đọc phần giữa.
    pub(crate) async fn price_bounds(&self) -> Result<Option<(i64, i64)>, Error> {
        let filter = PublicFilter { prices: PriceRange::default(), ..self.filter.clone() };
        let (picked, within) = (self.picked.clone(), self.within.clone());
        let (matching, stock) = (self.matching.clone(), self.stock.clone());
        let any = Narrow { filter: &filter, picked, within, matching, stock, ..*self };
        let mut ends = Vec::new();
        for descending in [false, true] {
            let end = candidates(&any, descending, true, None, 1).await?;
            // Mỗi nút bán một dòng khi chưa đọc hết: dòng đầu mới là đầu của danh sách.
            ends.extend(end.rows.first().map(|((amount, _), _)| *amount));
        }
        Ok(ends.first().copied().zip(ends.last().copied()))
    }
}

impl PublicService {
    pub(crate) async fn narrow<'a>(
        &self,
        shown: Shown<'a>,
        filter: &'a PublicFilter,
        deadline: Deadline,
    ) -> Result<Narrow<'a>, Error> {
        let (read, view) = (shown.read, shown.view);
        let picked = filter::resolve(read, view, &filter.attributes, deadline.left()).await?;
        let within = self.within(read, view, filter).await?;
        let matching = search::TEXTS.matches(read, filter.q.as_deref()).await?;
        let stock = match filter.in_stock {
            true => Some(Shelves::at(read, &view.tenant, view.units.as_deref()).await?),
            false => None,
        };
        Ok(Narrow { shown, filter, picked, within, matching, stock, deadline })
    }

    /// Một trang sản phẩm đang bán, kèm thương hiệu và giá của chúng.
    pub(crate) async fn products(
        &self,
        tenant: &TenantContext,
        view: &View,
        filter: &PublicFilter,
        asked: &Asked,
    ) -> Result<(Listing, Pagination), Error> {
        self.products_within(tenant, view, filter, asked, TIME_LIMIT).await
    }

    /// Như [`products`](Self::products), các câu tìm chạy tối đa `limit` cộng lại.
    pub(crate) async fn products_within(
        &self,
        tenant: &TenantContext,
        view: &View,
        filter: &PublicFilter,
        asked: &Asked,
        limit: Duration,
    ) -> Result<(Listing, Pagination), Error> {
        let read = tenant.db().read();
        let shown = Shown { read: &read, view, at: Timestamp::now() };
        let narrow = self.narrow(shown, filter, Deadline::new(limit)).await?;
        self.page_in(&narrow, asked).await
    }

    /// Một trang của danh sách `narrow`: danh sách công khai và bộ sưu tập (`collections/public.rs`) cùng đi qua đây.
    pub(crate) async fn page_in(
        &self,
        narrow: &Narrow<'_>,
        asked: &Asked,
    ) -> Result<(Listing, Pagination), Error> {
        let Shown { read, view, at } = narrow.shown;
        let (ids, pagination) = match asked.sort {
            Sort::Newest => newest(narrow, asked).await?,
            Sort::Price => by_price(narrow, asked).await?,
            Sort::Relevance => by_relevance(narrow, asked).await?,
        };
        let mut rows: HashMap<Uuid, Product> = HashMap::new();
        let mut fits = None;
        if !ids.is_empty() {
            let find = read.find::<Product>().filter(Product::ID.is_in(ids.clone()));
            rows = find.all().await?.into_iter().map(|row| (row.id, row)).collect();
            if narrow.is_filtered() {
                let wanted = view.sellable(read).with(narrow.variants(&narrow.picked));
                let find = read.find::<Variant>().filter(wanted);
                let find = find.filter(Variant::PRODUCT_ID.is_in(ids.clone()));
                let found =
                    find.within(narrow.deadline.left()).select((Variant::ID,)).all().await?;
                fits = Some(found.into_iter().map(|(id,)| id).collect::<HashSet<Uuid>>());
            }
        }
        let rows = ids.iter().filter_map(|id| rows.remove(id)).collect();
        let mut listing = self.listing_at(read, view, at, rows).await?;
        listing.fits = fits;
        if asked.sort == Sort::Price || !narrow.filter.prices.is_open() {
            let next = narrow.shown.next_change().await?;
            listing.prices.next_change = listing.prices.next_change.into_iter().chain(next).min();
        }
        let total = if asked.wants_total() {
            let find = read.find::<Product>().filter(narrow.products(&narrow.picked));
            Some(find.within(narrow.deadline.left()).count().await?)
        } else {
            None
        };
        let total = total.map(|total| u64::try_from(total).unwrap_or_default());
        let known = pagination.total;
        Ok((listing, pagination.with_total(total.or(known))))
    }
}

async fn newest(narrow: &Narrow<'_>, asked: &Asked) -> Result<(Vec<Uuid>, Pagination), Error> {
    let find = narrow.read().find::<Product>().filter(narrow.products(&narrow.picked));
    let mut find = find.within(narrow.deadline.left());
    if let Some((micros, id)) = asked.after {
        let at = Some(Timestamp::from_unix_micros(micros).ok_or_else(wrong_cursor)?);
        let opened = Product::FIRST_ACTIVE_AT;
        // Cận trước cho database nhảy thẳng tới chỗ đó trong index.
        let (bound, past) = if asked.descending() {
            (opened.lte(at), Cond::any().with(opened.lt(at)).with(Product::ID.lt(id)))
        } else {
            (opened.gte(at), Cond::any().with(opened.gt(at)).with(Product::ID.gt(id)))
        };
        find = find.filter(bound).filter(past);
    }
    let find = if asked.descending() {
        find.order_desc(Product::FIRST_ACTIVE_AT).order_desc(Product::ID)
    } else {
        find.order_asc(Product::FIRST_ACTIVE_AT).order_asc(Product::ID)
    };
    // Dư một dòng để biết còn trang sau. Hàng đang bán luôn có lúc mở bán.
    let find = find.limit(asked.limit() as u64 + 1);
    let rows = find.select((Product::ID, Product::FIRST_ACTIVE_AT)).all().await?;
    let key = |at: Option<Timestamp>| at.map(Timestamp::as_unix_micros).unwrap_or_default();
    let found = rows.into_iter().map(|(id, at)| (key(at), id)).collect();
    Ok(page(asked, found))
}

fn wrong_cursor() -> Error {
    Error::validation(vec![FieldError::new(
        "cursor",
        "invalid",
        "must be the `next_cursor` value of a previous page of the same list and sort, unchanged",
    )])
}

/// `found` có tối đa một mục dư so với trang.
fn page(asked: &Asked, mut found: Vec<Position>) -> (Vec<Uuid>, Pagination) {
    let more = found.len() > asked.limit();
    found.truncate(asked.limit());
    let next = found.last().copied().filter(|_| more);
    (found.into_iter().map(|(_, id)| id).collect(), asked.pagination(next))
}

/// Sắp theo giá. Không lọc: đọc dòng `whole`, mỗi sản phẩm một dòng (trừ combo). Đang lọc: đọc dòng của biến thể đạt điều kiện theo thứ tự
/// giá. Sản phẩm có nhiều dòng chỉ được nhận ở dòng RẺ NHẤT của nó; các dòng khác là chính nó ở chỗ khác trong thứ tự.
async fn by_price(narrow: &Narrow<'_>, asked: &Asked) -> Result<(Vec<Uuid>, Pagination), Error> {
    let wanted = asked.limit() + 1;
    let filtered = narrow.is_filtered();
    let mut found: Vec<Position> = Vec::new();
    let mut after = asked.after;
    for _ in 0..ROUNDS {
        let missing = wanted - found.len();
        let batch = if filtered { (missing * SPARE).min(BATCH_MAX) } else { missing };
        let read = candidates(narrow, asked.descending(), filtered, after, batch).await?;
        after = read.rows.last().map(|(at, _)| *at).or(after);
        let several = read.rows.iter().filter(|(_, one)| !one.is_nil()).map(|((_, id), _)| *id);
        let least = cheapest(narrow, filtered, several.collect()).await?;
        let kept = read.rows.into_iter().map(|(at, _)| at);
        found.extend(kept.filter(|(amount, id)| least.get(id).is_none_or(|least| least == amount)));
        if read.ended || found.len() >= wanted {
            return Ok(page(asked, found));
        }
    }
    let ids = found.into_iter().map(|(_, id)| id).collect();
    Ok((ids, asked.pagination(after)))
}

/// Một lượt đọc index theo thứ tự giá.
struct Candidates {
    /// Chỗ đứng, và một biến thể ở đó (`nil`: dòng của cả sản phẩm, nên sản phẩm không có dòng nào khác). Không lặp chỗ đứng.
    rows: Vec<(Position, Uuid)>,
    /// Không còn dòng nào sau đó.
    ended: bool,
}

/// `limit` chỗ đứng đầu tiên sau `after`.
async fn candidates(
    narrow: &Narrow<'_>,
    descending: bool,
    filtered: bool,
    after: Option<Position>,
    limit: usize,
) -> Result<Candidates, Error> {
    let read = narrow.read();
    let mut rows: Vec<(Position, Uuid)> = Vec::new();
    let mut ended = true;
    // Mỗi nút bán một câu, mỗi câu đi thẳng một đoạn index đã sắp; gộp lại vẫn đúng các dòng đầu.
    for here in narrow.shown.by_unit() {
        let mut find = read.find::<PriceSpan>().filter(here).filter(spans(narrow, filtered));
        find = find.within(narrow.deadline.left());
        if let Some((amount, id)) = after {
            let (price, product) = (PriceSpan::AMOUNT_MINOR, PriceSpan::PRODUCT_ID);
            let (bound, past) = if descending {
                (price.lte(amount), Cond::any().with(price.lt(amount)).with(product.lt(id)))
            } else {
                (price.gte(amount), Cond::any().with(price.gt(amount)).with(product.gt(id)))
            };
            find = find.filter(bound).filter(past);
        }
        let find = if descending {
            find.order_desc(PriceSpan::AMOUNT_MINOR).order_desc(PriceSpan::PRODUCT_ID)
        } else {
            find.order_asc(PriceSpan::AMOUNT_MINOR).order_asc(PriceSpan::PRODUCT_ID)
        };
        let columns = (PriceSpan::AMOUNT_MINOR, PriceSpan::PRODUCT_ID, PriceSpan::VARIANT_ID);
        let part = find.limit(limit as u64).select(columns).all().await?;
        ended &= part.len() < limit;
        rows.extend(part.into_iter().map(|(amount, id, variant)| ((amount, id), variant)));
    }
    rows.sort_unstable();
    if descending {
        rows.reverse();
    }
    if !ended {
        // Phần nào đọc đủ `limit` dòng thì có thể còn dòng sau dòng cuối của nó: chỉ chắc tới `limit` dòng đầu của cả tập gộp.
        rows.truncate(limit);
    }
    rows.dedup_by_key(|(at, _)| *at);
    Ok(Candidates { rows, ended })
}

/// Dòng giá thuộc danh sách này, chưa kể nơi bán. Mỗi điều kiện hỏi đúng một bảng, không lồng nhau: PostgreSQL chưa `ANALYZE` cũng không chọn
/// phải kế hoạch nối chéo.
fn spans(narrow: &Narrow<'_>, filtered: bool) -> Cond<PriceSpan> {
    let (read, view) = (narrow.read(), narrow.view());
    let products = read.sub(Product::ID).filter(view.on_shelf(read).with(narrow.within.clone()));
    let texts = view.texts(read, narrow.matching.clone());
    let sold = if filtered { narrow.shown.variant_sold() } else { narrow.shown.sold() };
    narrow
        .spans(&narrow.picked)
        .with(sold)
        .with(PriceSpan::WHOLE.eq(!filtered))
        .with(PriceSpan::PRODUCT_ID.exists_in(products, Product::ID))
        .with(PriceSpan::PRODUCT_ID.exists_in(texts, ProductText::PRODUCT_ID))
}

/// Giá thấp nhất trong danh sách này của mỗi sản phẩm `ids`.
async fn cheapest(
    narrow: &Narrow<'_>,
    filtered: bool,
    ids: HashSet<Uuid>,
) -> Result<HashMap<Uuid, i64>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let find = narrow.read().find::<PriceSpan>().filter(PriceSpan::PRODUCT_ID.is_in(ids));
    let find = find.filter(narrow.shown.anywhere()).filter(spans(narrow, filtered));
    let find = find.within(narrow.deadline.left());
    let least = find.select((PriceSpan::PRODUCT_ID, min(PriceSpan::AMOUNT_MINOR)));
    let least = least.group_by(PriceSpan::PRODUCT_ID).all().await?;
    Ok(least.into_iter().filter_map(|(id, amount)| Some((id, amount?))).collect())
}

/// Khớp chữ tìm nhất trước: bộ tìm của core, trên chữ ở ngôn ngữ đang hỏi.
async fn by_relevance(
    narrow: &Narrow<'_>,
    asked: &Asked,
) -> Result<(Vec<Uuid>, Pagination), Error> {
    let (read, view) = (narrow.read(), narrow.view());
    let products = read.sub(Product::ID).filter(view.on_shelf(read).with(narrow.within.clone()));
    let find = read
        .find::<ProductTextLine>()
        .filter(ProductTextLine::LOCALE.eq(view.locale.clone()))
        .filter(ProductTextLine::PRODUCT_ID.exists_in(products, Product::ID))
        .filter(narrow.fitting(&narrow.picked, ProductTextLine::PRODUCT_ID))
        .within(narrow.deadline.left());
    let page = search::SEARCH.page(find, narrow.filter.q.as_deref(), &asked.request).await?;
    Ok((page.data.into_iter().map(|line| line.product_id).collect(), page.pagination))
}

#[cfg(test)]
pub(crate) mod tests;
