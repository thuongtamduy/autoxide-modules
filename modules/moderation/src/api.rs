//! The contract of `moderation` for other modules: how a module declares what people type into it, and hands it over to be checked.
//!
//! A module that takes text or pictures from people implements [`Source`] and contributes it when it starts:
//!
//! ```ignore
//! context.contribute::<dyn moderation::api::Source>(Arc::new(crate::moderation::Declared))?;
//! ```
//!
//! - It works without this module: a contribution nobody reads costs nothing. Register `moderation` LAST in the server: it reads the
//!   contributions of the modules started before it.
//! - Every input field of the module is declared in one of three ways ([`Field::ai`], [`Field::keywords`], [`Field::skip`]). A test
//!   compares the declaration with the OpenAPI document (`api::testing`), so a new field nobody thought about fails the build.
//! - Passwords, one-time codes, secrets, payment cards and identity papers can never be declared to be read: the server refuses to start.
//! - This module only warns. It never hides, stops or changes anything of the source.
//! - It keeps ids and fingerprints, never the text: names and excerpts are read again from [`Source::load`] each time someone looks, so
//!   what the source no longer gives out is gone here too.

use std::collections::{BTreeMap, BTreeSet};

use autoxide_kernel::access::{Principal, ScopedPermission};
use autoxide_kernel::error::Error;
use autoxide_kernel::i18n::Language;
use autoxide_kernel::tenancy::TenantContext;
use uuid::Uuid;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

/// Most ids given to one call of [`Source::load`] and asked for by one call of [`Source::ids_after`].
pub const MAX_IDS: usize = 100;

/// A module that takes text or pictures from people. One per module.
// `#[async_trait]` (kernel re-export): Rust chưa gọi được `async fn` của trait qua `dyn Trait`.
#[autoxide_kernel::async_trait]
pub trait Source: Send + Sync {
    /// Name of the module, such as `catalog`.
    fn module(&self) -> &'static str;

    /// The kinds of records whose texts and pictures are read. Empty when every field is skipped.
    fn kinds(&self) -> &'static [Kind];

    /// How each input field of the module is treated.
    fn fields(&self) -> &'static [Field];

    /// The records `ids` (at most [`MAX_IDS`]) of the kind `kind` as they are saved now, read from the primary database
    /// (`read_latest`), in any order, with the text and pictures of every field declared for that kind. Leave out the ones that do not
    /// exist, are in the trash, or may not be shown to staff any more. Whatever is given out here is shown to people who hold
    /// [`Kind::read`] at [`Record::org_id`]: put nothing in it that they may not see. A constant number of queries, whatever the
    /// number of ids.
    async fn load(
        &self,
        tenant: &TenantContext,
        kind: &str,
        ids: &[Uuid],
        want: Want,
    ) -> Result<Vec<Record>, Error>;

    /// The next `limit` ids of the kind `kind` after `after` (`Uuid::nil()`: from the start), ascending: to read what was there
    /// before this module.
    async fn ids_after(
        &self,
        tenant: &TenantContext,
        kind: &str,
        after: Uuid,
        limit: u64,
    ) -> Result<Vec<Uuid>, Error>;
}

/// What the caller of [`Source::load`] will use, so that the rest is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Want {
    /// Texts only.
    Texts,
    /// Texts, and the ids of the pictures.
    TextsAndPictures,
}

/// What is worth looking for in a kind of records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Topic {
    /// Goods the law bans or restricts.
    Goods,
    /// How people treat each other: insults, threats, spam. No default words yet.
    Conduct,
}

/// A kind of records that are read.
#[derive(Debug, Clone, Copy)]
pub struct Kind {
    key: &'static str,
    label: &'static str,
    path: &'static str,
    read: &'static ScopedPermission,
    topics: &'static [Topic],
    changed: &'static [&'static str],
    removed: &'static [&'static str],
}

impl Kind {
    /// `key`: `<module>.<kind>`, the same as the part before `:` in the subject of its events (`catalog.product:<id>`). `label`: its
    /// name in English, singular (`product`). `path`: where the API answers one, with `{id}`. `read`: what a person must hold at the
    /// unit of a record to see it here, the same permission that shows it in its own module.
    pub const fn new(
        key: &'static str,
        label: &'static str,
        path: &'static str,
        read: &'static ScopedPermission,
    ) -> Self {
        Kind { key, label, path, read, topics: &[Topic::Goods], changed: &[], removed: &[] }
    }

    /// The events after which a record must be read again. Their subject is `<key>:<id>`.
    #[must_use]
    pub const fn changed_by(self, events: &'static [&'static str]) -> Self {
        Kind { changed: events, ..self }
    }

    /// The events after which a record is gone for good (the trash is not that: name it in [`changed_by`](Self::changed_by)).
    #[must_use]
    pub const fn removed_by(self, events: &'static [&'static str]) -> Self {
        Kind { removed: events, ..self }
    }

    /// What to look for; without this, [`Topic::Goods`].
    #[must_use]
    pub const fn looks_for(self, topics: &'static [Topic]) -> Self {
        Kind { topics, ..self }
    }

    pub const fn key(&self) -> &'static str {
        self.key
    }

    pub const fn label(&self) -> &'static str {
        self.label
    }

    pub const fn read(&self) -> &'static ScopedPermission {
        self.read
    }

    pub const fn topics(&self) -> &'static [Topic] {
        self.topics
    }

    pub const fn changed(&self) -> &'static [&'static str] {
        self.changed
    }

    pub const fn removed(&self) -> &'static [&'static str] {
        self.removed
    }

    /// Where the API answers the record `id`.
    pub fn address(&self, id: Uuid) -> String {
        self.path.replace("{id}", &id.to_string())
    }
}

/// How the text or picture of a field is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Scan {
    /// By words, and by an AI service when the shop turns that on.
    Ai,
    /// By words only: never leaves this server.
    Keywords,
    /// Not read, for this reason.
    Skip(&'static str),
}

/// How input fields of the module are treated. An input is named as in the OpenAPI document, `<schema>.<property>`
/// (`ProductTextRequest.name`); one that is not JSON is named by its operation, `POST /catalog/files`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    kind: &'static str,
    name: &'static str,
    scan: Scan,
    inputs: &'static [&'static str],
}

impl Field {
    /// What people type into `inputs` ends in the field `name` of the kind `kind` ([`Text::field`], [`Picture::field`]), and may be
    /// read by an AI service outside this server once the shop turns it on. For what the public sees anyway: never for the data of
    /// customers.
    pub const fn ai(
        kind: &'static str,
        name: &'static str,
        inputs: &'static [&'static str],
    ) -> Self {
        Field { kind, name, scan: Scan::Ai, inputs }
    }

    /// Like [`ai`](Self::ai), but only looked through for words, on this server.
    pub const fn keywords(
        kind: &'static str,
        name: &'static str,
        inputs: &'static [&'static str],
    ) -> Self {
        Field { kind, name, scan: Scan::Keywords, inputs }
    }

    /// `inputs` are not read. `reason`: a sentence in English a person can judge (personal data, a secret, neither text nor a
    /// picture…).
    pub const fn skip(reason: &'static str, inputs: &'static [&'static str]) -> Self {
        Field { kind: "", name: "", scan: Scan::Skip(reason), inputs }
    }

    /// The kind the field belongs to; empty when it is skipped.
    pub const fn kind(&self) -> &'static str {
        self.kind
    }

    /// Its name in the records; empty when it is skipped.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    pub const fn scan(&self) -> Scan {
        self.scan
    }

    pub const fn inputs(&self) -> &'static [&'static str] {
        self.inputs
    }
}

/// A record as it is saved now.
// `#[non_exhaustive]` + hàm dựng: thêm trường sau không làm hỏng module đang khai.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Record {
    pub id: Uuid,
    /// The unit of the organization tree it belongs to; the tenant's root for what every unit shares.
    pub org_id: Uuid,
    /// What people call it, plain text: its name or title.
    pub title: String,
    /// Every visitor of the website can see it now: published or on sale, within its dates, with nothing above it hidden. Say `false` when
    /// in doubt: only what is public is ever sent to an AI service.
    pub public: bool,
    pub texts: Vec<Text>,
    /// Filled when asked for ([`Want::TextsAndPictures`]).
    pub pictures: Vec<Picture>,
}

impl Record {
    pub fn new(id: Uuid, org_id: Uuid, title: impl Into<String>, public: bool) -> Self {
        Record { id, org_id, title: title.into(), public, texts: Vec::new(), pictures: Vec::new() }
    }

    /// Adds the text of the field `field` in the language `locale` (`None`: it has none). Plain text: take markup out first. An empty
    /// one is dropped. Several texts may share a field and a language (the labels of a menu): give each on its own.
    pub fn text(&mut self, field: &'static str, locale: Option<&str>, text: impl Into<String>) {
        let text = text.into();
        if !text.trim().is_empty() {
            self.texts.push(Text { field, locale: locale.map(str::to_owned), text, public: true });
        }
    }

    /// Adds a picture, a file of the module `files` attached to this record under `<kind>:<id>`
    /// (`autoxide_files::api::Attachments`), the only way it is ever read.
    pub fn picture(&mut self, field: &'static str, file_id: Uuid) {
        self.pictures.push(Picture { field, file_id, held_by: None, public: true });
    }

    /// Like [`picture`](Self::picture), for a file attached under another kind, `<held_by>:<id>` with the same id: a module that keeps
    /// the pictures of a text apart from its cover (`content.entry_body`).
    pub fn picture_held_by(&mut self, field: &'static str, file_id: Uuid, held_by: &'static str) {
        self.pictures.push(Picture { field, file_id, held_by: Some(held_by), public: true });
    }
}

/// A text of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Text {
    /// [`Field::name`] of the declaration.
    pub field: &'static str,
    pub locale: Option<String>,
    pub text: String,
    /// `false`: only staff see it, although the record is public: an edit of a published post that is not published yet. Words are looked
    /// for in it; it is never sent to an AI service. Set it after adding the text; `true` unless you do.
    pub public: bool,
}

/// A picture of a record.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Picture {
    /// [`Field::name`] of the declaration.
    pub field: &'static str,
    pub file_id: Uuid,
    /// The kind of record the file is attached to, when it is not the kind of the record itself.
    pub held_by: Option<&'static str>,
    /// As [`Text::public`]. Whether its file is public is asked later (`autoxide_files::api::Files::public_files`): do not check it here.
    pub public: bool,
}

/// Says what a text someone is typing seems to be, before it is saved. `moderation` publishes `dyn Advisor`; it starts after the
/// modules that use it, so ask for it with `context.later::<dyn Advisor>()`. Not installed: there is no advice, and nothing else changes.
#[autoxide_kernel::async_trait]
pub trait Advisor: Send + Sync {
    /// What `record` seems to be. Make it from what was typed, with `Uuid::nil()` as its id, and only the fields declared for `kind`
    /// ([`Record::text`]). Nothing is stored. The words are always looked for; an AI service is asked too, for a few seconds at most, when
    /// the shop turned that on for texts. Its troubles are told in [`Advice::ai`], never as an error.
    ///
    /// **Check first that the caller may write such a record**: this does not. `language`: of the reasons.
    async fn advise(
        &self,
        tenant: &TenantContext,
        principal: &Principal,
        kind: &str,
        record: &Record,
        language: Language,
    ) -> Result<Advice, Error>;
}

/// The answer of [`Advisor::advise`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Advice {
    /// Empty: nothing was found.
    pub groups: Vec<GroupAdvice>,
    pub ai: AiUse,
}

impl Advice {
    /// An answer (for fakes in the tests of other modules).
    pub fn new(groups: Vec<GroupAdvice>, ai: AiUse) -> Self {
        Advice { groups, ai }
    }
}

/// A group the text seems to belong to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupAdvice {
    /// Its code; `None`: keywords the shop added without a group.
    pub code: Option<String>,
    /// Its name, by language (`vi`, `en`).
    pub names: BTreeMap<String, String>,
    /// What to do, by language (`vi`, `en`).
    pub suggestion: BTreeMap<String, String>,
    /// Where, at least one.
    pub places: Vec<Place>,
}

/// Why: the place that points to a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// [`Text::field`].
    pub field: &'static str,
    pub locale: Option<String>,
    /// The text around it, on one line. Plain text.
    pub excerpt: String,
    /// The words found; `None`: the AI service thinks so.
    pub keyword: Option<String>,
    /// What the AI service said, on one short line. Untrusted: plain text, never HTML.
    pub reason: Option<String>,
}

/// What the AI service had to do with an [`Advice`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AiUse {
    /// The shop did not turn it on for texts: only words were looked for.
    Off,
    /// It answered.
    Used,
    /// The calls of today are used.
    LimitReached,
    /// It is slow or busy, or this person asks too often: try again in a minute.
    Busy,
    /// It does not work: someone must look at its settings.
    Unavailable,
}

impl AiUse {
    pub const fn as_str(self) -> &'static str {
        match self {
            AiUse::Off => "off",
            AiUse::Used => "used",
            AiUse::LimitReached => "limit_reached",
            AiUse::Busy => "busy",
            AiUse::Unavailable => "unavailable",
        }
    }
}

/// Parts of a name that mark what no field may be declared to read, whatever the module says.
const NEVER_READ: [&str; 21] = [
    "password",
    "passwords",
    "passwd",
    "passcode",
    "otp",
    "totp",
    "pin",
    "secret",
    "secrets",
    "token",
    "tokens",
    "credential",
    "credentials",
    "cvv",
    "cvc",
    "card",
    "cccd",
    "cmnd",
    "passport",
    "citizen",
    "identity",
];
/// Parts of a name that mark the data of a person: never for an AI service outside.
const NEVER_AI: [&str; 9] = [
    "email",
    "emails",
    "phone",
    "phones",
    "birthday",
    "birthdate",
    "dob",
    "recipient",
    "subscriber",
];

/// The words of `ProductTextRequest.meta_title`: `product`, `text`, `request`, `meta`, `title`; of `CCCDRequest`: `cccd`, `request`.
fn words(name: &str) -> Vec<String> {
    let characters: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (at, character) in characters.iter().enumerate() {
        if !character.is_alphanumeric() {
            words.push(String::new());
            continue;
        }
        // Chữ hoa mở từ mới, trừ khi nằm giữa một dãy viết hoa liền.
        let before = at.checked_sub(1).is_some_and(|before| characters[before].is_uppercase());
        let after = characters.get(at + 1).is_some_and(|after| after.is_lowercase());
        if character.is_uppercase() && (!before || after) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.extend(character.to_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

/// What is wrong with a declaration, one English sentence each; empty: nothing. The server refuses to start with any.
pub fn problems(source: &dyn Source) -> Vec<String> {
    let module = source.module();
    let mut problems = Vec::new();
    let mut keys = BTreeSet::new();
    for kind in source.kinds() {
        let key = kind.key();
        if !key.strip_prefix(module).is_some_and(|rest| rest.starts_with('.')) {
            problems.push(format!("kind `{key}`: must start with `{module}.`"));
        }
        if !keys.insert(key) {
            problems.push(format!("kind `{key}`: declared twice"));
        }
        if kind.changed().is_empty() {
            problems.push(format!("kind `{key}`: names no event after which it is read again"));
        }
        if !source.fields().iter().any(|field| field.kind() == key) {
            problems.push(format!("kind `{key}`: no field belongs to it"));
        }
    }
    let (mut read, mut skipped) = (BTreeSet::new(), BTreeSet::new());
    for field in source.fields() {
        if let Scan::Skip(reason) = field.scan() {
            if reason.split_whitespace().count() < 3 {
                problems.push(format!("`{}`: say why it is not read", field.inputs().join("`, `")));
            }
            skipped.extend(field.inputs().iter().copied());
            continue;
        }
        if !keys.contains(field.kind()) {
            problems.push(format!("field `{}`: unknown kind `{}`", field.name(), field.kind()));
        }
        for name in field.inputs().iter().copied().chain([field.name()]) {
            let words = words(name);
            if let Some(word) = words.iter().find(|word| NEVER_READ.contains(&word.as_str())) {
                problems.push(format!(
                    "`{name}`: a field with `{word}` in its name (password, one-time code, secret, payment card, identity paper) \
                     can never be read; declare it with `Field::skip`"
                ));
            }
            let person = words.iter().find(|word| NEVER_AI.contains(&word.as_str()));
            if let (Scan::Ai, Some(word)) = (field.scan(), person) {
                problems.push(format!(
                    "`{name}`: a field with `{word}` in its name is the data of a person and never goes to an AI service"
                ));
            }
        }
        read.extend(field.inputs().iter().copied());
    }
    for both in read.intersection(&skipped) {
        problems.push(format!("`{both}`: declared both to be read and to be skipped"));
    }
    problems
}
