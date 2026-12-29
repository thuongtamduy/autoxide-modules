//! Test của bộ kiểm thân bài: từng loại nội dung bị chặn, vị trí lỗi, đếm chữ.

use serde_json::json;

use super::*;

/// (vị trí, mã) của mọi lỗi khi kiểm `body`.
fn problems(body: Value) -> Vec<(String, String)> {
    let mut found = Vec::new();
    assert!(check(&body, &mut found).is_none(), "accepted: {body}");
    found.into_iter().map(|error| (error.field, error.code)).collect()
}

fn doc(content: Value) -> Value {
    json!({"type": "doc", "content": content})
}

fn paragraph_with_link(href: &str) -> Value {
    doc(json!([{"type": "paragraph", "content": [
        {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": href}}]}
    ]}]))
}

fn embed(url: &str) -> Value {
    doc(json!([{"type": "embed", "attrs": {"url": url}}]))
}

#[test]
fn than_bai_hop_le_dem_chu_tieng_viet() {
    let image = Uuid::now_v7();
    let body = doc(json!([
        {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Đà Lạt"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Xin chào ", "marks": [{"type": "bold"}]},
            {"type": "text", "text": "bạn", "marks": [{"type": "link", "attrs": {"href": "https://example.com", "target": "_blank", "rel": "noopener noreferrer nofollow", "class": null}}]},
            {"type": "hardBreak"},
            {"type": "text", "text": "— mùa hoa"}
        ]},
        {"type": "image", "attrs": {"fileId": image.to_string(), "alt": "Hồ", "caption": "Hồ Xuân Hương"}},
        {"type": "bulletList", "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "một"}]}]}]},
        {"type": "orderedList", "attrs": {"start": 3, "type": null}, "content": [{"type": "listItem", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "hai"}]}]}]},
        {"type": "blockquote", "content": [{"type": "paragraph", "content": [{"type": "text", "text": "ba", "marks": [{"type": "italic"}, {"type": "underline"}, {"type": "strike"}, {"type": "code"}]}]}]},
        {"type": "codeBlock", "attrs": {"language": "rust"}, "content": [{"type": "text", "text": "fn main() {}"}]},
        {"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableHeader", "attrs": {"colspan": 1, "rowspan": 1, "colwidth": null}, "content": [{"type": "paragraph"}]},
            {"type": "tableCell", "attrs": {"colwidth": [120]}, "content": [{"type": "paragraph", "content": [{"type": "text", "text": "ô"}]}]}
        ]}]},
        {"type": "embed", "attrs": {"url": "https://www.youtube.com/embed/abc"}},
        {"type": "paragraph", "content": [{"type": "text", "text": "#", "marks": [{"type": "link", "attrs": {"href": "#muc-1"}}]}, {"type": "text", "text": "/", "marks": [{"type": "link", "attrs": {"href": "/blog/da-lat"}}]}]},
        {"type": "horizontalRule"}
    ]));
    let mut found = Vec::new();
    let checked = check(&body, &mut found).unwrap_or_else(|| panic!("{found:?}"));
    // Đà Lạt (2) + Xin chào bạn (3) + mùa hoa (2) + Hồ Xuân Hương (3) + một, hai, ba (3) + fn main() {} (2: `{}`
    // không có chữ) + ô (1) = 16; `—`, `#`, `/` đứng riêng không tính.
    assert_eq!(checked.word_count, 16);
    assert_eq!(checked.reading_time_minutes, 1);
    assert_eq!(serde_json::from_str::<Value>(&checked.json).unwrap(), body);
    assert_eq!(check(&empty(), &mut found), Some(CheckedBody::empty()));
    assert!(found.is_empty());
}

#[test]
fn dem_chu_va_thoi_gian_doc() {
    assert_eq!(count_words("Đường đến Đà Lạt"), 4);
    // Dấu viết bằng ký tự tổ hợp (NFD) vẫn là một chữ.
    assert_eq!(count_words("Đa\u{300} La\u{323}t"), 2);
    assert_eq!(count_words("  một\u{a0}hai\tba\n— 10.000đ  "), 4);
    assert_eq!(count_words("— … !!"), 0);
    assert_eq!(reading_minutes(0), 0);
    assert_eq!(reading_minutes(1), 1);
    assert_eq!(reading_minutes(238), 1);
    assert_eq!(reading_minutes(239), 2);
    assert_eq!(reading_minutes(i32::MAX), i32::MAX / 238 + 1);
}

#[test]
fn bao_moi_loi_mot_lan_kem_vi_tri() {
    let body = doc(json!([
        {"type": "paragraph", "content": [
            {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {"href": "javascript:alert(1)"}}]},
            {"type": "text", "text": "y", "marks": [{"type": "link", "attrs": {"href": "//evil.example"}}]}
        ]},
        {"type": "script", "content": []},
        {"type": "image", "attrs": {"src": "https://evil.example/x.png"}},
        {"type": "heading", "attrs": {"level": 1, "onclick": "x"}, "content": [{"type": "text", "text": "h"}]},
        {"type": "embed", "attrs": {"url": "https://evil.example/video"}},
        {"type": "paragraph", "style": "color:red"},
        {"type": "text", "text": "loose"},
        {"type": "paragraph", "content": [{"type": "text", "text": "z", "marks": [{"type": "highlight"}]}]}
    ]));
    let expected = [
        ("body.content[0].content[0].marks[0].attrs.href", "unsafe_link"),
        ("body.content[0].content[1].marks[0].attrs.href", "unsafe_link"),
        ("body.content[1].type", "not_allowed"),
        ("body.content[2].attrs.src", "not_allowed"),
        ("body.content[2].attrs.fileId", "required"),
        ("body.content[3].attrs.onclick", "not_allowed"),
        ("body.content[3].attrs.level", "range"),
        ("body.content[4].attrs.url", "host_not_allowed"),
        ("body.content[5].style", "not_allowed"),
        ("body.content[6].type", "misplaced"),
        ("body.content[7].content[0].marks[0].type", "not_allowed"),
    ];
    let expected: Vec<(String, String)> =
        expected.iter().map(|(field, code)| ((*field).to_owned(), (*code).to_owned())).collect();
    assert_eq!(problems(body), expected);
}

#[test]
fn chan_link_scheme_nguy_hiem() {
    for href in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        " javascript:alert(1)",
        "java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "\u{200b}javascript:alert(1)",
        "&#106;avascript:alert(1)",
        "%6Aavascript:alert(1)",
        "data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==",
        "DATA:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "VBScript:msgbox(1)",
        "file:///etc/passwd",
        "ftp://example.com/x",
        "blob:https://example.com/1",
        "//evil.example",
        "/\\evil.example",
        "\\\\evil.example",
        "https:evil.example",
        "https:/evil.example",
        "https://",
        "http:///x",
        "mailto:",
        "evil.example",
        "trang.html",
        "",
        "/a\"onmouseover=\"alert(1)",
        "https://example.com/<script>",
        "https://example.com/\u{202E}gpj.exe",
        "/a\u{200B}b",
        "https://bank.example@evil.example",
        "http://user:pass@evil.example/x",
        "https://@evil.example",
    ] {
        assert!(!safe_link(href), "{href:?}");
        assert_eq!(
            problems(paragraph_with_link(href)),
            [(
                "body.content[0].content[0].marks[0].attrs.href".to_owned(),
                "unsafe_link".to_owned()
            )],
            "{href:?}"
        );
    }
    let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LENGTH));
    assert!(!safe_link(&long));
    for href in [
        "https://example.com",
        "HTTPS://example.com/a?b=c#d",
        "http://example.com:8080/x",
        "https://example.com/@ten?a=b@c#d@e",
        "mailto:ban@example.com",
        "tel:+84000000000",
        "/",
        "/blog/da-lat?trang=2#binh-luan",
        "#muc-1",
    ] {
        assert!(safe_link(href), "{href:?}");
    }
    // Link không có `href`, hay `href` không phải chuỗi.
    for attrs in [json!(null), json!({}), json!({"href": 1})] {
        let body = doc(json!([{"type": "paragraph", "content": [
            {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": attrs}]}
        ]}]));
        assert_eq!(problems(body).len(), 1);
    }
}

#[test]
fn chan_thuoc_tinh_link_la() {
    let body = doc(json!([{"type": "paragraph", "content": [
        {"type": "text", "text": "x", "marks": [{"type": "link", "attrs": {
            "href": "/a", "target": "_self", "rel": "opener", "class": "btn", "onclick": "alert(1)"
        }}]}
    ]}]));
    let path = "body.content[0].content[0].marks[0].attrs";
    let codes: Vec<(String, String)> = problems(body);
    assert_eq!(
        codes,
        [
            (format!("{path}.onclick"), "not_allowed".to_owned()),
            (format!("{path}.target"), "invalid".to_owned()),
            (format!("{path}.rel"), "invalid".to_owned()),
            (format!("{path}.class"), "invalid".to_owned()),
        ]
    );
}

#[test]
fn chan_nhung_ngoai_danh_sach() {
    for url in [
        "https://evil.example/video",
        "http://www.youtube.com/watch?v=a",
        "//www.youtube.com/watch?v=a",
        "javascript:alert(1)//youtube.com",
        "data:text/html,youtube.com",
        "https://evil.com\\.youtube.com/x",
        "https://youtube.com\\@evil.com/x",
        "https://youtube.com@evil.com/x",
        "https://youtube.com:443@evil.com/x",
        "https://youtube.com.evil.com/x",
        "https://evilyoutube.com/x",
        "https://.youtube.com/x",
        "https://www.youtube.com/watch?v=a b",
        "https://www.youtube.com/watch?v=a\"><script>",
        "https://youtube.com。evil.com/x",
        "https://..youtube.com/embed/a",
        // Host đúng nhưng không phải dạng nhúng: trang thường (cấm đặt trong iframe), chuyển hướng, host con khác.
        "https://www.youtube.com/watch?v=abc",
        "https://youtu.be/abc",
        "https://www.youtube.com/redirect?q=https://evil.example",
        "https://www.youtube.com/embed/",
        "https://www.youtube.com/embed/../redirect",
        "https://www.youtube.com/embed/a/b",
        "https://www.youtube.com/embed/a%2F..",
        "https://evil.youtube.com/embed/a",
        "https://vimeo.com/1",
        "https://player.vimeo.com/video",
        "https://www.youtube.com:443/embed/a",
        "",
    ] {
        assert!(!embed_allowed(url), "{url:?}");
        assert_eq!(
            problems(embed(url)),
            [("body.content[0].attrs.url".to_owned(), "host_not_allowed".to_owned())],
            "{url:?}"
        );
    }
    for url in [
        "https://www.youtube.com/embed/dQw4w9WgXcQ",
        "https://youtube.com/embed/a-b_c?start=30",
        "https://www.youtube-nocookie.com/embed/abc#t=1",
        "https://player.vimeo.com/video/1",
        "https://PLAYER.VIMEO.COM/video/1",
    ] {
        assert!(embed_allowed(url), "{url:?}");
    }
    // Embed thiếu `url`, hay kèm thuộc tính lạ (`html`, `src`).
    assert_eq!(
        problems(doc(json!([{"type": "embed"}]))),
        [("body.content[0].attrs.url".to_owned(), "host_not_allowed".to_owned())]
    );
    let found = problems(doc(json!([{"type": "embed", "attrs": {
        "url": "https://player.vimeo.com/video/1", "html": "<iframe src=x>"
    }}])));
    assert_eq!(found, [("body.content[0].attrs.html".to_owned(), "not_allowed".to_owned())]);
}

#[test]
fn chan_node_mark_va_khoa_la() {
    // Node HTML thô, iframe, khối "html" của vài editor: không có trong danh sách.
    for kind in ["html", "iframe", "script", "rawHtml", "doc", "heading1"] {
        assert_eq!(
            problems(doc(json!([{"type": kind}]))),
            [("body.content[0].type".to_owned(), "not_allowed".to_owned())],
            "{kind}"
        );
    }
    // Node đặt sai chỗ.
    let misplaced = doc(json!([
        {"type": "listItem", "content": []},
        {"type": "hardBreak"},
        {"type": "paragraph", "content": [{"type": "paragraph"}]},
        {"type": "bulletList", "content": [{"type": "paragraph"}]},
        {"type": "codeBlock", "content": [{"type": "text", "text": "x", "marks": [{"type": "bold"}]}]}
    ]));
    assert_eq!(
        problems(misplaced),
        [
            ("body.content[0].type".to_owned(), "misplaced".to_owned()),
            ("body.content[1].type".to_owned(), "misplaced".to_owned()),
            ("body.content[2].content[0].type".to_owned(), "misplaced".to_owned()),
            ("body.content[3].content[0].type".to_owned(), "misplaced".to_owned()),
            ("body.content[4].content[0].marks".to_owned(), "not_allowed".to_owned()),
        ]
    );
    // Mark lạ, khoá lạ trên mark, `marks` trên node không phải chữ, kiểu dữ liệu sai.
    let odd = doc(json!([
        {"type": "paragraph", "marks": [{"type": "bold"}], "content": [
            {"type": "text", "text": "a", "marks": [{"type": "textStyle", "attrs": {"color": "red"}}]},
            {"type": "text", "text": "b", "marks": [{"type": "bold", "attrs": {"style": "x"}}]},
            {"type": "text", "text": ""},
            {"type": "text", "text": "c", "marks": "bold"}
        ]},
        {"type": "paragraph", "content": "chữ"},
        "chữ",
        {"content": []}
    ]));
    assert_eq!(
        problems(odd),
        [
            ("body.content[0].marks".to_owned(), "not_allowed".to_owned()),
            ("body.content[0].content[0].marks[0].type".to_owned(), "not_allowed".to_owned()),
            ("body.content[0].content[1].marks[0].attrs".to_owned(), "not_allowed".to_owned()),
            ("body.content[0].content[2].text".to_owned(), "required".to_owned()),
            ("body.content[0].content[3].marks".to_owned(), "invalid".to_owned()),
            ("body.content[1].content".to_owned(), "invalid".to_owned()),
            ("body.content[2]".to_owned(), "invalid".to_owned()),
            ("body.content[3].type".to_owned(), "required".to_owned()),
        ]
    );
    // Thuộc tính sai giá trị.
    let attrs = doc(json!([
        {"type": "orderedList", "attrs": {"start": 0, "type": "disc"}, "content": []},
        {"type": "codeBlock", "attrs": {"language": "<script>"}},
        {"type": "table", "content": [{"type": "tableRow", "content": [
            {"type": "tableCell", "attrs": {"colspan": 0, "rowspan": 1000, "colwidth": "wide"}}
        ]}]},
        {"type": "image", "attrs": {"fileId": "khong-phai-uuid", "alt": 1}},
        {"type": "heading", "attrs": "2"}
    ]));
    let cell = "body.content[2].content[0].content[0].attrs";
    assert_eq!(
        problems(attrs),
        [
            ("body.content[0].attrs.start".to_owned(), "range".to_owned()),
            ("body.content[0].attrs.type".to_owned(), "invalid".to_owned()),
            ("body.content[1].attrs.language".to_owned(), "invalid".to_owned()),
            (format!("{cell}.colspan"), "range".to_owned()),
            (format!("{cell}.rowspan"), "range".to_owned()),
            (format!("{cell}.colwidth"), "invalid".to_owned()),
            ("body.content[3].attrs.fileId".to_owned(), "required".to_owned()),
            ("body.content[3].attrs.alt".to_owned(), "invalid".to_owned()),
            ("body.content[4].attrs".to_owned(), "invalid".to_owned()),
            ("body.content[4].attrs.level".to_owned(), "range".to_owned()),
        ]
    );
}

#[test]
fn qua_sau_qua_lon_qua_nhieu() {
    // Quá sâu: báo một lần ở node đầu tiên vượt.
    let mut deep = json!({"type": "paragraph"});
    for _ in 0..40 {
        deep = json!({"type": "blockquote", "content": [deep]});
    }
    let found = problems(doc(json!([deep])));
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].1, "too_deep");
    assert_eq!(found[0].0.matches("content[0]").count(), MAX_DEPTH + 1);

    // Quá lớn: một lỗi, không đi cây.
    let big = doc(
        json!([{"type": "paragraph", "content": [{"type": "text", "text": "x".repeat(MAX_BYTES)}]}]),
    );
    assert_eq!(problems(big), [("body".to_owned(), "too_large".to_owned())]);

    // Quá nhiều node.
    let many: Vec<Value> = (0..=MAX_NODES).map(|_| json!({"type": "horizontalRule"})).collect();
    assert_eq!(problems(doc(json!(many))), [("body".to_owned(), "too_many_nodes".to_owned())]);

    // Quá nhiều lỗi: cắt ở trần, thêm một dòng "còn nữa".
    let bad: Vec<Value> = (0..300).map(|_| json!({"type": "script"})).collect();
    let found = problems(doc(json!(bad)));
    assert_eq!(found.len(), MAX_ERRORS + 1);
    assert_eq!(found.last().unwrap(), &("body".to_owned(), "too_many_errors".to_owned()));

    // Không phải tài liệu.
    for body in [json!({"type": "paragraph"}), json!([]), json!("chữ"), json!({"content": []})] {
        assert_eq!(problems(body.clone()), [("body".to_owned(), "invalid".to_owned())], "{body}");
    }
    assert_eq!(
        problems(json!({"type": "doc", "content": [], "attrs": {}})),
        [("body.attrs".to_owned(), "not_allowed".to_owned())]
    );
}

/// Id file chỉ nhận dạng chuẩn: không `urn:uuid:`, ngoặc, chữ hoa, bỏ gạch nối.
#[test]
fn id_file_chi_dang_chuan() {
    let id = "67e55044-10b1-426f-9247-bb680e5fe0c8";
    let image = |file: &str| doc(json!([{"type": "image", "attrs": {"fileId": file}}]));
    let mut found = Vec::new();
    assert!(check(&image(id), &mut found).is_some(), "{found:?}");
    for file in
        [format!("urn:uuid:{id}"), format!("{{{id}}}"), id.to_uppercase(), id.replace('-', "")]
    {
        assert_eq!(
            problems(image(&file)),
            [("body.content[0].attrs.fileId".to_owned(), "required".to_owned())],
            "{file}"
        );
    }
}

/// Khoá / loại node lạ rất dài: lỗi chỉ chép lại một đoạn ngắn, response không phình theo input.
#[test]
fn loi_khong_chep_lai_chuoi_dai() {
    let long = "k".repeat(10_000);
    let mut found = Vec::new();
    let body = doc(json!([{"type": long.clone(), long.clone(): 1}]));
    assert!(check(&body, &mut found).is_none());
    let text =
        serde_json::to_string(&found.iter().map(|e| (&e.field, &e.code)).collect::<Vec<_>>())
            .unwrap();
    assert!(text.len() < 500, "{text}");
    let mut found = Vec::new();
    let body = doc(json!([{"type": "paragraph", long.clone(): 1}]));
    assert!(check(&body, &mut found).is_none());
    assert!(found[0].field.chars().count() < 100, "{}", found[0].field);
}

/// Quá nhiều node VÀ quá nhiều lỗi: cả hai lỗi tổng đều được báo.
#[test]
fn qua_nhieu_node_va_loi_bao_ca_hai() {
    let bad: Vec<Value> = (0..=MAX_NODES).map(|_| json!({"type": "x"})).collect();
    let found = problems(doc(json!(bad)));
    assert_eq!(found.len(), MAX_ERRORS + 2);
    assert_eq!(found[MAX_ERRORS], ("body".to_owned(), "too_many_nodes".to_owned()));
    assert_eq!(found[MAX_ERRORS + 1], ("body".to_owned(), "too_many_errors".to_owned()));
}

#[test]
fn dau_van_tay_doi_theo_than_bai() {
    let a = fingerprint(r#"{"content":[],"type":"doc"}"#);
    assert_eq!(a.len(), 16);
    assert_eq!(a, fingerprint(r#"{"content":[],"type":"doc"}"#));
    assert_ne!(a, fingerprint(r#"{"content":[{"type":"horizontalRule"}],"type":"doc"}"#));
    // Giá trị chuẩn của FNV-1a 64 bit: ổn định giữa các bản build.
    assert_eq!(fingerprint(""), "cbf29ce484222325");
    assert_eq!(fingerprint("a"), "af63dc4c8601ec8c");
}
