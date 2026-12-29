//! Tính trước câu trả lời của `PublicService::resolve` ở địa chỉ của các mục đang bị ẩn, SAU một thay đổi chưa ghi: thay đổi nào làm 451 thành
//! thứ khác thì `restrictions_hold.rs` từ chối.
//!
//! Đi đúng thứ tự của `public_resolve.rs` ([`Website::steps`]) cho TỪNG website: mỗi website có tiền tố, nút thấy được và tiền tố từng dùng của
//! riêng nó, nên gộp chung thì vừa sót vừa từ chối oan. Đổi thứ tự tra ở đó thì đổi cả ở đây; test ngẫu nhiên trong
//! `restrictions_hold_tests.rs` so hai bên.
//!
//! Chuyên mục / thẻ nhường mục bị ẩn: `resolve` trả 451 ở đó dù chúng đứng trước, vì chúng tự hiện khi có bài đầu tiên (đăng, chuyển nút, gỡ
//! ẩn bài khác), quá nhiều đường để chặn từng cái. Nên ở đây chúng để riêng ([`Seen`]): có bài hay chưa đều tính là "có thể hiện".

use std::collections::{HashMap, HashSet};

use autoxide_kernel::db::{Queries as _, TenantTx};
use autoxide_kernel::error::Error;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

use crate::addresses::{self, Mounted, Mounts, PREFIXED, scope_of};
use crate::prefix_history::{READ_MAX, Used, UsedPrefix};
use crate::public::PublishedListing;
use crate::redirects::{AUTO, GONE, Redirect, SITE};
use crate::redirects_auto::Owner;
use crate::redirects_chain::scopes;
use crate::scope;
use crate::service::EntryKind;
use crate::terms_model::{Term, TermText};

/// Số giá trị tối đa mỗi câu đọc: dưới trần tham số của cả hai database.
const BATCH: usize = 1000;

/// Một địa chỉ như ghi trong bảng: (phạm vi, đường dẫn sau tiền tố).
pub(crate) type Stored = (String, String);

/// Một website như người đọc thấy nó.
#[derive(Debug, Clone)]
pub(crate) struct Website {
    mounted: Mounted,
    /// Nút mà dữ liệu ở đó website thấy; `None`: cả khách.
    units: Option<Vec<Uuid>>,
    /// Các tiền tố từng dùng (phạm vi, tiền tố), mới trước.
    old: Vec<Stored>,
}

/// Một bước tra ở một địa chỉ trong bảng: thứ đang hiện ở đó, thứ đang hiện dưới một tiền tố từng dùng (thành 301), hay chuyển hướng.
#[derive(Debug, PartialEq, Eq)]
enum Step {
    Live(Stored),
    Former(Stored),
    Moved(Stored),
}

impl Website {
    /// Mọi website của `mounts`. `known`: các tiền tố đã ghi (`content_prefix`); `coming`: đang dùng mà có thể chưa ghi, theo thứ tự sẽ ghi.
    pub(crate) async fn all(
        transaction: &TenantTx,
        tenant: &TenantContext,
        mounts: &Mounts,
        known: &[UsedPrefix],
        coming: &[&[Used]],
    ) -> Result<Vec<Website>, Error> {
        let mut all = Vec::with_capacity(mounts.websites().len());
        for mounted in mounts.websites() {
            let units = match mounted.org {
                Some(org) => Some(scope::chain(transaction, tenant, org).await?),
                None => None,
            };
            all.push(Website::new(tenant, mounted.clone(), units, known, coming));
        }
        Ok(all)
    }

    fn new(
        tenant: &TenantContext,
        mounted: Mounted,
        units: Option<Vec<Uuid>>,
        known: &[UsedPrefix],
        coming: &[&[Used]],
    ) -> Website {
        let root = [addresses::tenant_unit(tenant)];
        let mine = units.as_deref().unwrap_or(&root);
        let mut rows: Vec<&UsedPrefix> =
            known.iter().filter(|row| mine.contains(&row.org_id)).collect();
        rows.sort_unstable_by_key(|row| row.id);
        let mut seen: Vec<(Uuid, &str, &str)> = rows
            .into_iter()
            .map(|row| (row.org_id, row.scope.as_str(), row.prefix.as_str()))
            .collect();
        for (org, scope, prefix) in coming.iter().copied().flatten() {
            let row = (*org, *scope, prefix.as_str());
            if mine.contains(org) && !seen.contains(&row) {
                seen.push(row);
            }
        }
        let newest = seen.into_iter().rev().take(usize::try_from(READ_MAX).unwrap_or(usize::MAX));
        let old = newest.map(|(_, scope, prefix)| (scope.to_owned(), prefix.to_owned())).collect();
        Website { mounted, units, old }
    }

    pub(crate) fn key(&self) -> Option<&str> {
        self.mounted.key.as_deref()
    }

    /// Website này, nhưng ở quy ước của `other`: nơi người đọc của nút này đã vào trước khi website được khai.
    pub(crate) fn seen_as(&self, other: &Website) -> Website {
        Website { units: self.units.clone(), ..other.clone() }
    }

    /// Các địa chỉ người đọc gõ được cho thứ ghi ở `(scope, path)`, kể cả dưới tiền tố từng dùng.
    pub(crate) fn addresses(&self, scope: &str, path: &str) -> Vec<String> {
        let mut all = vec![self.mounted.address.prefixes.full(scope, path)];
        let old = self.old.iter().filter(|(own, _)| own == scope);
        all.extend(old.map(|(_, prefix)| format!("{prefix}{path}")));
        all
    }

    /// Các bước tra địa chỉ `address`, theo thứ tự.
    fn steps(&self, address: &str) -> Vec<Step> {
        let prefixes = &self.mounted.address.prefixes;
        let mut places = vec![(SITE.to_owned(), address.to_owned())];
        for scope in PREFIXED {
            let part = addresses::part(prefixes.of(scope), address);
            places.extend(part.map(|part| (scope.to_owned(), part)));
        }
        let live = places.iter().cloned().map(Step::Live);
        let mut steps: Vec<Step> = live.chain(places.iter().cloned().map(Step::Moved)).collect();
        for (scope, prefix) in &self.old {
            if prefixes.of(scope) == prefix {
                continue;
            }
            if let Some(part) = addresses::part(prefix, address) {
                steps.push(Step::Former((scope.clone(), part.clone())));
                steps.push(Step::Moved((scope.clone(), part)));
            }
        }
        steps
    }

    /// Mọi chỗ trong bảng mà câu trả lời ở `address` phụ thuộc vào.
    pub(crate) fn places(&self, address: &str) -> Vec<Stored> {
        let steps = self.steps(address).into_iter();
        steps
            .map(|step| match step {
                Step::Live(place) | Step::Former(place) | Step::Moved(place) => place,
            })
            .collect()
    }

    fn sees(&self, org: Uuid) -> bool {
        self.units.as_ref().is_none_or(|units| units.contains(&org))
    }
}

/// Người đọc nhận gì ở một địa chỉ, không kể chuyên mục / thẻ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Nothing,
    /// 451.
    Hidden,
    /// Mục hay chuyển hướng này.
    Shown,
}

/// Người đọc nhận gì ở một địa chỉ, khi các chuyên mục / thẻ ở đó có bài.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Seen {
    pub answer: Answer,
    /// Chuyên mục / thẻ có trang ở chính địa chỉ này, trước `answer`: mục bị ẩn ở đây thì trang đó cũng trả 451.
    pub page: Option<Uuid>,
    /// Có chuyên mục / thẻ (trang của nó hay 301 tới nó) trước `answer`.
    pub term: bool,
}

#[derive(Debug, Clone)]
struct Live {
    owner: Owner,
    org: Uuid,
}

#[derive(Debug, Clone)]
struct Moved {
    org: Uuid,
    owner: Option<Owner>,
    auto: bool,
    gone: bool,
}

/// Thứ đang có ở các địa chỉ cần xét, trong một ngôn ngữ.
#[derive(Debug, Clone, Default)]
pub(crate) struct Content {
    live: HashMap<Stored, Live>,
    moved: HashMap<Stored, Moved>,
}

/// Địa chỉ của một thứ đổi từ `old` sang `new`.
pub(crate) struct Leaving<'a> {
    pub owner: Owner,
    pub org: Uuid,
    pub scope: &'a str,
    pub old: Option<&'a str>,
    pub new: Option<&'a str>,
}

/// Một thay đổi đang được kiểm.
pub(crate) enum Edit<'a> {
    Moves(&'a [Leaving<'a>]),
    Redirect(&'a Redirect),
    /// Các mục `ids`, cùng địa chỉ cũ của chúng, sang nút `org`.
    Transfer {
        ids: &'a [Uuid],
        org: Uuid,
    },
}

impl Content {
    pub(crate) async fn read(
        transaction: &TenantTx,
        locale: &str,
        places: &HashSet<Stored>,
    ) -> Result<Content, Error> {
        let mut content = Content::default();
        let paths: HashSet<&str> = places.iter().map(|(_, path)| path.as_str()).collect();
        let paths: Vec<String> = paths.into_iter().map(str::to_owned).collect();
        for paths in paths.chunks(BATCH) {
            content.read_some(transaction, locale, paths).await?;
        }
        Ok(content)
    }

    async fn read_some(
        &mut self,
        transaction: &TenantTx,
        locale: &str,
        paths: &[String],
    ) -> Result<(), Error> {
        let kinds = [EntryKind::Page, EntryKind::Post].map(|kind| kind.as_str().to_owned());
        let entries: Vec<(Uuid, Uuid, String, String)> = transaction
            .find::<PublishedListing>()
            .filter(PublishedListing::KIND.is_in(kinds))
            .filter(PublishedListing::LOCALE.eq(locale.to_owned()))
            .filter(PublishedListing::PATH.is_in(paths.iter().cloned()))
            .select((
                PublishedListing::ENTRY_ID,
                PublishedListing::ORG_ID,
                PublishedListing::KIND,
                PublishedListing::PATH,
            ))
            .all()
            .await?;
        for (id, org, kind, path) in entries {
            let live = Live { owner: Owner::Entry(id), org };
            self.live.insert((scope_of(&kind).to_owned(), path), live);
        }
        let slugs = paths.iter().filter_map(|path| path.strip_prefix('/')).map(str::to_owned);
        let texts: Vec<(Uuid, String, String)> = transaction
            .find::<TermText>()
            .filter(TermText::LOCALE.eq(locale.to_owned()))
            .filter(TermText::KIND.is_in(["category", "tag"].map(str::to_owned)))
            .filter(TermText::SLUG.is_in(slugs))
            .select((TermText::TERM_ID, TermText::KIND, TermText::SLUG))
            .all()
            .await?;
        let homes: Vec<(Uuid, Uuid)> = transaction
            .find::<Term>()
            .filter(Term::ID.is_in(texts.iter().map(|(id, ..)| *id)))
            .select((Term::ID, Term::ORG_ID))
            .all()
            .await?;
        let homes: HashMap<Uuid, Uuid> = homes.into_iter().collect();
        for (id, kind, slug) in texts {
            let Some(org) = homes.get(&id).copied() else { continue };
            let live = Live { owner: Owner::Term(id), org };
            self.live.insert((scope_of(&kind).to_owned(), format!("/{slug}")), live);
        }
        let redirects: Vec<Redirect> = transaction
            .find::<Redirect>()
            .filter(Redirect::LOCALE.eq(locale.to_owned()))
            .filter(Redirect::SCOPE.is_in(scopes()))
            .filter(Redirect::FROM_PATH.is_in(paths.iter().cloned()))
            .all()
            .await?;
        for row in redirects {
            self.redirect(&row);
        }
        Ok(())
    }

    /// Chuyển hướng `row` được ghi, thay dòng đang ở nguồn của nó.
    pub(crate) fn redirect(&mut self, row: &Redirect) {
        let moved = Moved {
            org: row.org_id,
            owner: Owner::of(row),
            auto: row.source == AUTO,
            gone: row.status_code == GONE,
        };
        self.moved.insert((row.scope.clone(), row.from_path.clone()), moved);
    }

    /// Bỏ các thay đổi `changes`: người gọi đã ghi bản đăng mới (hay slug mới) rồi mới kiểm, còn chuyển hướng thì chưa.
    pub(crate) fn undo(&mut self, changes: &[Leaving<'_>]) {
        let place = |scope: &str, path: &str| (scope.to_owned(), path.to_owned());
        for change in changes {
            let Some(new) = change.new.map(|new| place(change.scope, new)) else { continue };
            if self.live.get(&new).is_some_and(|live| live.owner == change.owner) {
                self.live.remove(&new);
            }
        }
        for change in changes {
            if let Some(old) = change.old {
                let live = Live { owner: change.owner, org: change.org };
                self.live.insert(place(change.scope, old), live);
            }
        }
    }

    /// Như `redirects_auto::follow` sẽ ghi: địa chỉ mới là của nó, địa chỉ cũ nhận chuyển hướng tự động trừ khi ở đó có chuyển hướng tay, và
    /// các chuyển hướng tự động cũ hơn của nó theo tình trạng mới.
    pub(crate) fn follow(&mut self, changes: &[Leaving<'_>]) {
        let place = |scope: &str, path: &str| (scope.to_owned(), path.to_owned());
        for change in changes {
            let Some(old) = change.old.map(|old| place(change.scope, old)) else { continue };
            if self.live.get(&old).is_some_and(|live| live.owner == change.owner) {
                self.live.remove(&old);
            }
        }
        for change in changes {
            let gone = change.new.is_none();
            for row in self.moved.values_mut() {
                if row.auto && row.owner == Some(change.owner) {
                    row.gone = gone;
                }
            }
            if let Some(new) = change.new {
                let new = place(change.scope, new);
                // Chuyên mục chưa có bài không lấy địa chỉ cũ của chuyên mục khác: để cả hai, cái nào hiện được đều tính.
                if change.owner.entry().is_some() {
                    self.moved.remove(&new);
                }
                self.live.insert(new, Live { owner: change.owner, org: change.org });
            }
            let Some(old) = change.old.map(|old| place(change.scope, old)) else { continue };
            if self.moved.get(&old).is_none_or(|row| row.auto) {
                let (org, owner) = (change.org, Some(change.owner));
                self.moved.insert(old, Moved { org, owner, auto: true, gone });
            }
        }
    }

    /// Như `transfer.rs::set_unit` sẽ ghi: các mục `ids` và chuyển hướng tự động của chúng sang nút `org`, địa chỉ giữ nguyên.
    pub(crate) fn transfer(&mut self, ids: &[Uuid], org: Uuid) {
        let goes = |owner: Owner| owner.entry().is_some_and(|id| ids.contains(&id));
        for live in self.live.values_mut().filter(|live| goes(live.owner)) {
            live.org = org;
        }
        for row in self.moved.values_mut().filter(|row| row.auto && row.owner.is_some_and(goes)) {
            row.org = org;
        }
    }

    /// Người đọc ngôn ngữ `locale` nhận gì ở `address` của `website`. `hidden`: các mục đang bị ẩn.
    pub(crate) fn answer(
        &self,
        website: &Website,
        locale: &str,
        hidden: &HashMap<Uuid, Uuid>,
        address: &str,
    ) -> Seen {
        let mut seen = Seen { answer: Answer::Nothing, page: None, term: false };
        if !website.mounted.address.locales.allows(locale) {
            return seen;
        }
        let entry = |id: Uuid| match hidden.contains_key(&id) {
            true => Answer::Hidden,
            false => Answer::Shown,
        };
        for step in website.steps(address) {
            let answer = match &step {
                Step::Live(place) | Step::Former(place) => {
                    let live = self.live.get(place).filter(|live| website.sees(live.org));
                    match live.map(|live| live.owner) {
                        None => continue,
                        Some(Owner::Entry(id)) => entry(id),
                        Some(Owner::Term(id)) => {
                            seen.term = true;
                            if matches!(step, Step::Live(_)) {
                                seen.page = seen.page.or(Some(id));
                            }
                            continue;
                        }
                    }
                }
                Step::Moved(place) => {
                    let row = self.moved.get(place).filter(|row| website.sees(row.org));
                    let Some(row) = row else { continue };
                    match row.owner.filter(|_| row.auto) {
                        Some(Owner::Entry(id)) if entry(id) == Answer::Hidden => Answer::Hidden,
                        // 410 tự động của một trang nhường mọi thứ sau nó.
                        _ if row.auto && row.gone && place.0 == SITE => continue,
                        Some(Owner::Term(_)) if !row.gone => {
                            seen.term = true;
                            continue;
                        }
                        _ => Answer::Shown,
                    }
                }
            };
            return Seen { answer, ..seen };
        }
        seen
    }
}
