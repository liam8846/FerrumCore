use super::windows_drain;

#[test]
fn windows_drain_reuses_the_prepared_standard_plan_without_changing_cleanup() {
    let template = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../templates/standard/src/main.rs"),
    )
    .expect("獨立標準模板");
    let (start, finish) = template
        .split_once("plan.run(application).await")
        .expect("正式標準模板使用已準備的啟動計畫");
    let instrumented = windows_drain(&template).expect("連接測試用停止通知");
    let changed = instrumented
        .strip_prefix(start)
        .and_then(|text| text.strip_suffix(finish))
        .expect("僅替換停機通知");
    assert!(changed.starts_with("plan.run_until(application,"));
    assert!(changed.ends_with(".await"));
    assert!(windows_drain(&instrumented).is_err());
    assert!(windows_drain(&template.repeat(2)).is_err());
}
