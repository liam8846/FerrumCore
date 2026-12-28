use super::*;

#[test]
fn query_params_parse_valid_inputs_and_reject_abuse() -> Result<(), StatusCode> {
    assert!(QueryParams::parse(None)?.is_empty());
    assert!(QueryParams::parse(Some(""))?.is_empty());
    let parsed = QueryParams::parse(Some("page=2&q=hello+world%21&flag"))?;
    assert_eq!(parsed.len(), 3);
    assert_eq!(parsed.get("page"), Some("2"));
    assert_eq!(parsed.get("q"), Some("hello world!"));
    assert_eq!(parsed.get("flag"), Some(""));

    let too_many = (0..33)
        .map(|i| format!("k{i}=1"))
        .collect::<Vec<_>>()
        .join("&");
    let too_long = format!("q={}", "a".repeat(2047));
    for invalid in [
        "a=1&&b=2",
        "=1",
        "a=1&a=2",
        "bad=%2",
        "bad=%ZZ",
        "bad=%00",
        "bad=%7F",
        "bad=%C2%80",
        "bad=%FF",
        too_many.as_str(),
        too_long.as_str(),
    ] {
        assert_eq!(
            QueryParams::parse(Some(invalid)),
            Err(StatusCode::BAD_REQUEST)
        );
    }
    Ok(())
}

#[test]
fn reply_and_success_status_map_expected_codes() {
    let ok = Reply::ok(42);
    assert_eq!(ok.status(), SuccessStatus::Ok);
    assert_eq!(ok.status().as_u16(), 200);
    assert_eq!(ok.body(), Some(&42));

    let created = Reply::created("new");
    assert_eq!(created.status(), SuccessStatus::Created);
    assert_eq!(created.status().as_u16(), 201);

    let accepted = Reply::accepted("queued");
    assert_eq!(accepted.status(), SuccessStatus::Accepted);
    assert_eq!(accepted.status().as_u16(), 202);

    let empty = Reply::no_content();
    assert_eq!(empty.status(), SuccessStatus::NoContent);
    assert_eq!(empty.status().as_u16(), 204);
    assert!(empty.body().is_none());
    assert!(empty.headers().is_empty());

    let with_location = Reply::created(1)
        .with_header(ResponseHeader::Location, "/api/v1/items/1")
        .expect("合法位置標頭");
    assert_eq!(
        with_location.headers(),
        &[(ResponseHeader::Location, "/api/v1/items/1".to_owned())]
    );
    assert!(
        Reply::ok(1)
            .with_header(ResponseHeader::ETag, "\"v1\"")
            .expect("合法 ETag")
            .with_header(ResponseHeader::ETag, "\"v2\"")
            .is_err()
    );
    for invalid_header in ["", "bad\r\nvalue", "中文"] {
        assert!(
            Reply::ok(1)
                .with_header(ResponseHeader::Link, invalid_header)
                .is_err()
        );
    }
    assert!(
        Reply::ok(1)
            .with_header(ResponseHeader::Location, "a".repeat(513))
            .is_err()
    );
}

#[derive(Debug, Eq, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterQuery {
    page: Option<u32>,
    active: Option<bool>,
    tag: Option<String>,
}

#[test]
fn query_params_support_typed_parsing_and_struct_deserialization() -> Result<(), StatusCode> {
    let parsed = QueryParams::parse(Some("page=3&active=true&tag=rust"))?;
    assert_eq!(parsed.parse_as::<u32>("page").ok(), Some(Some(3)));
    assert_eq!(parsed.parse_as::<u32>("missing").ok(), Some(None));
    assert!(parsed.parse_as::<u32>("tag").is_err());

    let typed: FilterQuery = parsed.deserialize().expect("合法查詢結構");
    assert_eq!(
        typed,
        FilterQuery {
            page: Some(3),
            active: Some(true),
            tag: Some("rust".into()),
        }
    );

    let empty = QueryParams::parse(None)?;
    assert_eq!(
        empty.deserialize::<FilterQuery>().expect("全部選填"),
        FilterQuery {
            page: None,
            active: None,
            tag: None,
        }
    );

    let unknown = QueryParams::parse(Some("extra=1"))?;
    assert!(unknown.deserialize::<FilterQuery>().is_err());

    let bad_bool = QueryParams::parse(Some("active=yes"))?;
    assert!(bad_bool.deserialize::<FilterQuery>().is_err());

    let bad_num = QueryParams::parse(Some("page=-1"))?;
    assert!(bad_num.deserialize::<FilterQuery>().is_err());
    Ok(())
}

#[test]
fn path_params_parse_as_rejects_missing_and_invalid_without_leaking() {
    let mut map = BTreeMap::new();
    map.insert("id".to_owned(), "42".to_owned());
    map.insert("bad".to_owned(), "secret-not-a-number".to_owned());
    let params = PathParams(map);
    assert_eq!(params.parse_as::<u64>("id").ok(), Some(42));
    for name in ["missing", "bad"] {
        let err = params.parse_as::<u64>(name).expect_err("無效路徑參數");
        assert_eq!(err.code().as_str(), "http.invalid_request");
        assert!(!format!("{err:?}").contains("secret-not-a-number"));
    }
}
