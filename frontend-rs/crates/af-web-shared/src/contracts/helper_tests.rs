use super::{try_decode, try_rows};
use af_web_core::api::INVALID_RESPONSE;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, PartialEq, Deserialize)]
struct Row {
    id: i64,
}

#[test]
fn try_decode_names_the_field_that_does_not_match() {
    let renamed = json!({"identifier": 4});
    let error = try_decode::<Row>(&renamed).unwrap_err();
    assert_eq!(error.code.as_deref(), Some(INVALID_RESPONSE));
    assert!(error.message.contains("`id`"), "{}", error.message);
    assert_eq!(try_decode::<Row>(&json!({"id": 4})), Ok(Row { id: 4 }));
}

#[test]
fn try_rows_reports_the_row_that_does_not_match() {
    let body = json!({"items": [{"id": 1}, {"id": "two"}, {"id": 3}]});
    let error = try_rows::<Row>(&body).unwrap_err();
    assert_eq!(error.code.as_deref(), Some(INVALID_RESPONSE));
    assert!(error.message.contains("row 2 of 3"), "{}", error.message);
    assert_eq!(
        try_rows::<Row>(&json!([{"id": 1}])),
        Ok(vec![Row { id: 1 }])
    );
}

#[test]
fn try_rows_tells_an_empty_list_from_a_missing_one() {
    for empty in [
        json!([]),
        json!({"items": []}),
        json!({"items": null}),
        Value::Null,
    ] {
        assert_eq!(try_rows::<Row>(&empty), Ok(vec![]), "{empty}");
    }
    for body in [json!({}), json!({"rows": []}), json!("[]"), json!(false)] {
        let error = try_rows::<Row>(&body).expect_err("no list in this body");
        assert_eq!(error.code.as_deref(), Some(INVALID_RESPONSE), "{body}");
    }
}
