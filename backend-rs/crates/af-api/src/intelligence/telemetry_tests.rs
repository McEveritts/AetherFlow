use super::telemetry::merge_ai_predictions;
use af_models::ResourcePredictions;

#[test]
fn an_ai_prediction_changes_only_known_fields_and_never_their_types() {
    let measured = ResourcePredictions {
        trend_summary: "Measured".into(),
        cpu_trend: "stable".into(),
        disk_trend: "increasing".into(),
        days_until_disk_full: 40,
        anomalies: vec!["Memory pressure".into()],
        confidence_score: Some(0.8),
        generated_at: "2026-12-01T00:00:00Z".into(),
        ..Default::default()
    };
    let report = merge_ai_predictions(
        &measured,
        r#"{"trend_summary":"Predicted","cpu_trend":"increasing","warnings":["Busy"],"made_up":1,"anomalies":null,"confidence_score":null}"#,
    )
    .unwrap();
    assert_eq!(
        report,
        ResourcePredictions {
            trend_summary: "Predicted".into(),
            cpu_trend: "increasing".into(),
            warnings: vec!["Busy".into()],
            ..measured.clone()
        }
    );
    for answer in [
        r#"{"cpu_trend":["increasing"]}"#,
        r#"{"confidence_score":"high"}"#,
        r#"["increasing"]"#,
        "The server looks healthy.",
    ] {
        assert!(merge_ai_predictions(&measured, answer).is_err(), "{answer}");
    }
}
