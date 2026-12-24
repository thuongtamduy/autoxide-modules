//! Checks a declaration against what the module really takes in. For the tests of a module that implements [`Source`]:
//!
//! ```ignore
//! let document = serde_json::to_value(app.openapi()).unwrap();
//! let missing = moderation::api::testing::undeclared(&document, "catalog", &[&crate::moderation::Declared]);
//! assert_eq!(missing, Vec::<String>::new());
//! ```

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{Record, Scan, Source, Want, problems, words};

/// Every source the running program has: `app.api::<Sources>()`, for the test of the whole server.
pub struct Sources(pub Vec<std::sync::Arc<dyn Source>>);

/// What an input field holds, as far as the document tells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// Text, a picture, or something the document does not describe: must be declared.
    Content,
    /// The document itself says it is a secret (`writeOnly`, `format: password`): never read, nothing to declare.
    Secret,
}

/// What is wrong between the declaration of the module `module` and `openapi`, the OpenAPI document of the running program (all of it,
/// or the part of the module): input fields nobody declared, declared ones that no longer exist, secrets declared to be read, and
/// everything [`problems`] finds. Empty: nothing. `sources`: the source of the module, or none when it has none yet.
///
/// Every property of every request body counts when it can hold text (a string without a fixed list of values and without a format of
/// its own, such as a date), when it names a file (`…file_id`, `…file_ids`), or when the document does not say what it is. Numbers,
/// yes / no, dates, ids of other records and fixed lists cannot hold what is looked for. Addresses and query parameters are not
/// stored, so they do not count.
pub fn undeclared(openapi: &Value, module: &str, sources: &[&dyn Source]) -> Vec<String> {
    let inputs = inputs(openapi, module);
    let mut found = Vec::new();
    let fix = format!(
        "declare it in the `moderation::api::Source` of the module `{module}` (modules/{module}/src/moderation.rs): \
         `Field::ai`, `Field::keywords` or `Field::skip` with the reason"
    );
    let mut declared = BTreeSet::new();
    for source in sources.iter().filter(|source| source.module() == module) {
        found.extend(problems(*source));
        for field in source.fields() {
            for input in field.inputs().iter().copied() {
                declared.insert(input);
                match inputs.get(input) {
                    None => found.push(format!(
                        "`{input}` is declared but no request of `{module}` has it (renamed, removed, or never text): take it out \
                         of modules/{module}/src/moderation.rs"
                    )),
                    Some(Holds::Secret) if !matches!(field.scan(), Scan::Skip(_)) => found.push(
                        format!("`{input}` is a secret (write-only) and can never be read: use `Field::skip`"),
                    ),
                    Some(_) => {}
                }
            }
        }
    }
    for (input, holds) in &inputs {
        if *holds == Holds::Content && !declared.contains(input.as_str()) {
            found.push(format!("new input field `{input}`: {fix}"));
        }
    }
    found
}

/// Modules with request bodies in `openapi` (the first part of the address after `/api/v1/`).
pub fn modules_with_input(openapi: &Value) -> BTreeSet<String> {
    let paths = openapi.get("paths").and_then(Value::as_object);
    let with_body = paths.into_iter().flatten().filter(|(_, item)| {
        let mut operations = item.as_object().into_iter().flat_map(|item| item.values());
        operations.any(|operation| operation.get("requestBody").is_some())
    });
    with_body
        .filter_map(|(path, _)| path.strip_prefix("/api/v1/")?.split('/').next().map(str::to_owned))
        .collect()
}

/// The fields declared to be read that `records` never show, `<kind>.<name>`: a declaration without its text in [`Source::load`].
/// `records`: of each kind, some that have every field filled, loaded with [`Want::TextsAndPictures`].
pub fn never_loaded(source: &dyn Source, records: &[(&str, Vec<Record>)]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    for (kind, records) in records {
        for record in records {
            seen.extend(record.texts.iter().map(|text| (*kind, text.field)));
            seen.extend(record.pictures.iter().map(|picture| (*kind, picture.field)));
        }
    }
    let read = source.fields().iter().filter(|field| !matches!(field.scan(), Scan::Skip(_)));
    let mut missing: Vec<String> = read
        .filter(|field| !seen.contains(&(field.kind(), field.name())))
        .map(|field| format!("{}.{} is declared but never loaded", field.kind(), field.name()))
        .collect();
    let known = |kind: &str, name: &str| {
        source.fields().iter().any(|field| field.kind() == kind && field.name() == name)
    };
    let unknown = seen.iter().filter(|(kind, name)| !known(kind, name));
    missing.extend(unknown.map(|(kind, name)| format!("{kind}.{name} is loaded but not declared")));
    missing.sort();
    missing.dedup();
    missing
}

/// Loads every record of every kind of `source`, with pictures: for [`never_loaded`].
pub async fn load_all(
    source: &dyn Source,
    tenant: &autoxide_kernel::tenancy::TenantContext,
) -> Result<Vec<(&'static str, Vec<Record>)>, autoxide_kernel::error::Error> {
    let mut all = Vec::new();
    for kind in source.kinds() {
        let ids = source.ids_after(tenant, kind.key(), uuid::Uuid::nil(), 100).await?;
        let records = source.load(tenant, kind.key(), &ids, Want::TextsAndPictures).await?;
        all.push((kind.key(), records));
    }
    Ok(all)
}

/// `<schema>.<property>` → what it holds, for every request body of `module`.
fn inputs(openapi: &Value, module: &str) -> BTreeMap<String, Holds> {
    let prefix = format!("/api/v1/{module}");
    let mut walk = Walk { openapi, found: BTreeMap::new() };
    for (path, item) in openapi.get("paths").and_then(Value::as_object).into_iter().flatten() {
        if path != &prefix && !path.starts_with(&format!("{prefix}/")) {
            continue;
        }
        for (method, operation) in item.as_object().into_iter().flatten() {
            let bodies = operation.pointer("/requestBody/content").and_then(Value::as_object);
            for (media, body) in bodies.into_iter().flatten() {
                let tail = path.strip_prefix("/api/v1").unwrap_or(path);
                let name = format!("{} {tail}", method.to_uppercase());
                if media == "application/json" || media.ends_with("+json") {
                    walk.schema(
                        body.get("schema").unwrap_or(&Value::Null),
                        &name,
                        None,
                        &mut Vec::new(),
                    );
                } else {
                    walk.found.insert(name, Holds::Content);
                }
            }
        }
    }
    walk.found
}

struct Walk<'a> {
    openapi: &'a Value,
    found: BTreeMap<String, Holds>,
}

impl<'a> Walk<'a> {
    /// `owner.property` is the place of `schema`; `open`: the named schemas being read, so that a tree does not go on for ever.
    fn schema(
        &mut self,
        schema: &'a Value,
        owner: &str,
        property: Option<&str>,
        open: &mut Vec<&'a str>,
    ) {
        if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
            let name = name.rsplit('/').next().unwrap_or(name);
            let target = self.openapi.pointer(&format!("/components/schemas/{name}"));
            let target = target.unwrap_or(&Value::Null);
            if open.contains(&name) {
                return;
            }
            open.push(name);
            // Kiểu có trường của riêng nó thì tên đầu vào mang tên kiểu đó; kiểu chỉ bọc một chữ (enum, chuỗi) vẫn là trường của bên chứa.
            let own = ["properties", "oneOf", "anyOf", "allOf"]
                .iter()
                .any(|key| target.get(key).is_some());
            match (own, property) {
                (true, _) => self.schema(target, name, None, open),
                (false, property) => self.schema(target, owner, property, open),
            }
            open.pop();
            return;
        }
        let mut inside = false;
        for key in ["oneOf", "anyOf", "allOf"] {
            for part in schema.get(key).and_then(Value::as_array).into_iter().flatten() {
                inside = true;
                self.schema(part, owner, property, open);
            }
        }
        for (name, part) in
            schema.get("properties").and_then(Value::as_object).into_iter().flatten()
        {
            inside = true;
            self.schema(part, owner, Some(name), open);
        }
        if let Some(items) = schema.get("items") {
            inside = true;
            self.schema(items, owner, property, open);
        }
        if let Some(values) = schema.get("additionalProperties").filter(|values| values.is_object())
        {
            inside = true;
            self.schema(values, owner, property, open);
        }
        if let Some(holds) = holds(schema, property, inside) {
            let name = match property {
                Some(property) => format!("{owner}.{property}"),
                None => owner.to_owned(),
            };
            // Cùng một tên gặp ở hai chỗ: chỗ nào chứa được chữ thì tính chỗ đó.
            let entry = self.found.entry(name).or_insert(holds);
            if holds == Holds::Content {
                *entry = Holds::Content;
            }
        }
    }
}

/// What a place without parts of its own holds; `None`: nothing that could be looked through.
fn holds(schema: &Value, property: Option<&str>, inside: bool) -> Option<Holds> {
    let types: Vec<&str> = match schema.get("type") {
        Some(Value::String(one)) => vec![one],
        Some(Value::Array(many)) => many.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let text = types.contains(&"string");
    // Không nói kiểu, hay "một object" mà không nói bên trong có gì: có thể chứa chữ.
    let unknown = !inside && !text && (types.is_empty() || types.contains(&"object"));
    if !text && !unknown {
        return None;
    }
    if schema.get("enum").is_some() || schema.get("const").is_some() {
        return None;
    }
    let format = schema.get("format").and_then(Value::as_str);
    let hidden = schema.get("writeOnly").and_then(Value::as_bool) == Some(true);
    if hidden || format == Some("password") {
        return Some(Holds::Secret);
    }
    let file = property.is_some_and(|name| {
        let words = words(name);
        words.iter().any(|word| word == "file")
            && words.iter().any(|word| word == "id" || word == "ids")
    });
    match format {
        Some("uuid") if !file => None,
        Some("date" | "date-time" | "time" | "duration") => None,
        _ => Some(Holds::Content),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Field, Kind};
    use super::*;
    use autoxide_kernel::access::ScopedPermission;
    use autoxide_kernel::error::Error;
    use autoxide_kernel::tenancy::TenantContext;
    use serde_json::json;
    use uuid::Uuid;

    const READ: ScopedPermission = ScopedPermission::new("shop.read", "Read.");
    const KINDS: &[Kind] =
        &[Kind::new("shop.item", "item", "/api/v1/shop/{id}", &READ)
            .changed_by(&["shop.item_saved"])];

    struct Shop(&'static [Field]);

    #[autoxide_kernel::async_trait]
    impl Source for Shop {
        fn module(&self) -> &'static str {
            "shop"
        }
        fn kinds(&self) -> &'static [Kind] {
            KINDS
        }
        fn fields(&self) -> &'static [Field] {
            self.0
        }
        async fn load(
            &self,
            _: &TenantContext,
            _: &str,
            _: &[Uuid],
            _: Want,
        ) -> Result<Vec<Record>, Error> {
            Ok(Vec::new())
        }
        async fn ids_after(
            &self,
            _: &TenantContext,
            _: &str,
            _: Uuid,
            _: u64,
        ) -> Result<Vec<Uuid>, Error> {
            Ok(Vec::new())
        }
    }

    fn document() -> Value {
        json!({
            "paths": {
                "/api/v1/shop/items": {"post": {"requestBody": {"content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/ItemRequest"}
                }}}}},
                "/api/v1/shop/file": {"post": {"requestBody": {"content": {"text/csv": {}}}}},
                "/api/v1/shopping": {"post": {"requestBody": {"content": {"text/csv": {}}}}},
            },
            "components": {"schemas": {
                "Status": {"type": "string", "enum": ["on", "off"]},
                "ItemRequest": {"type": "object", "properties": {
                    "name": {"type": ["string", "null"]},
                    "names": {"type": "object", "additionalProperties": {"type": "string"}},
                    "status": {"oneOf": [{"type": "null"}, {"$ref": "#/components/schemas/Status"}]},
                    "count": {"type": "integer"},
                    "org_id": {"type": "string", "format": "uuid"},
                    "photo_file_ids": {"type": "array", "items": {"type": "string", "format": "uuid"}},
                    "values": {"type": "object"},
                    "login": {"type": "string", "writeOnly": true},
                    "parts": {"type": "array", "items": {"$ref": "#/components/schemas/ItemRequest"}},
                    "part": {"oneOf": [{"type": "null"}, {"$ref": "#/components/schemas/PartRequest"}]},
                }},
                "PartRequest": {"type": "object", "properties": {"note": {"type": "string"}}},
            }},
        })
    }

    #[test]
    fn moi_truong_chua_duoc_chu_deu_phai_khai() {
        let found = undeclared(&document(), "shop", &[]);
        let names: Vec<&str> = found.iter().map(|line| line.split('`').nth(1).unwrap()).collect();
        let expected = [
            "ItemRequest.name",
            "ItemRequest.names",
            "ItemRequest.photo_file_ids",
            "ItemRequest.values",
            "POST /shop/file",
            "PartRequest.note",
        ];
        assert_eq!(names, expected);
        // Câu báo chỉ đúng file phải sửa.
        assert!(found[0].contains("modules/shop/src/moderation.rs"), "{}", found[0]);
        assert_eq!(
            modules_with_input(&document()).into_iter().collect::<Vec<_>>(),
            ["shop", "shopping"]
        );
    }

    #[test]
    fn khai_du_thi_het_va_khai_thua_thi_bao() {
        const ALL: &[Field] = &[
            Field::ai("shop.item", "name", &["ItemRequest.name", "ItemRequest.names"]),
            Field::ai("shop.item", "photos", &["ItemRequest.photo_file_ids"]),
            Field::keywords("shop.item", "note", &["PartRequest.note"]),
            Field::skip("Numbers and codes only.", &["ItemRequest.values", "POST /shop/file"]),
        ];
        assert_eq!(undeclared(&document(), "shop", &[&Shop(ALL)]), Vec::<String>::new());
        const EXTRA: &[Field] = &[
            Field::ai(
                "shop.item",
                "name",
                &["ItemRequest.name", "ItemRequest.names", "ItemRequest.gone"],
            ),
            Field::ai("shop.item", "photos", &["ItemRequest.photo_file_ids"]),
            Field::keywords("shop.item", "note", &["PartRequest.note", "ItemRequest.login"]),
            Field::skip("Numbers and codes only.", &["ItemRequest.values", "POST /shop/file"]),
        ];
        let found = undeclared(&document(), "shop", &[&Shop(EXTRA)]);
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(found[0].contains("`ItemRequest.gone` is declared but"), "{found:?}");
        assert!(found[1].contains("`ItemRequest.login` is a secret"), "{found:?}");
    }

    #[test]
    fn khong_khai_duoc_mat_khau_the_giay_to_tuy_than() {
        for input in [
            "SignInRequest.password",
            "R.otp_code",
            "R.api_secret",
            "R.accessToken",
            "R.card_number",
            "R.cccd",
            "R.passport_no",
            "CCCDRequest.value",
            "R.cardCVV",
            "ResetPasswordRequest.value",
        ] {
            let inputs: &'static [&'static str] = Box::leak(Box::new([input]));
            let fields: &'static [Field] =
                Box::leak(Box::new([Field::keywords("shop.item", "note", inputs)]));
            let found = problems(&Shop(fields));
            assert!(
                found.iter().any(|line| line.contains("can never be read")),
                "{input}: {found:?}"
            );
        }
        // Dữ liệu của một người: quét từ khoá được, gửi cho AI thì không.
        const EMAIL: &[Field] = &[Field::ai("shop.item", "note", &["R.reply_email"])];
        assert!(problems(&Shop(EMAIL))[0].contains("never goes to an AI service"));
        const WORDS: &[Field] = &[Field::keywords("shop.item", "note", &["R.reply_email"])];
        assert_eq!(problems(&Shop(WORDS)), Vec::<String>::new());
        // Bỏ qua phải nói lý do; một trường không vừa quét vừa bỏ.
        const BOTH: &[Field] = &[
            Field::ai("shop.item", "note", &["R.note"]),
            Field::skip("", &["R.note"]),
            Field::ai("shop.other", "x", &["R.x"]),
        ];
        let found = problems(&Shop(BOTH));
        assert_eq!(found.len(), 3, "{found:?}");
    }
}
