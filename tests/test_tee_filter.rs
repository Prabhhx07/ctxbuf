use ctxbuf::tee_filter::{detect_profile, mask_command_output};

#[test]
fn test_tee_filter_masks_verbose_cargo_log_while_keeping_errors() {
    let mut raw = String::new();
    for i in 0..200 {
        raw.push_str(&format!("   Compiling crate_{i} v0.1.0\n"));
        raw.push_str(&format!("test module::test_ok_{i} ... ok\n"));
    }
    raw.push_str("error[E0308]: mismatched types\n  --> src/main.rs:12:5\n");
    raw.push_str("test result: FAILED. 200 passed; 1 failed;\n");

    assert_eq!(detect_profile(&["cargo".into(), "test".into()]), "cargo");
    let masked = mask_command_output("cargo", &raw, "tee_filter_1.log");
    assert!(masked.len() < raw.len() / 4, "expected >75% reduction");
    assert!(masked.contains("error[E0308]: mismatched types"));
    assert!(masked.contains("test result: FAILED"));
    assert!(masked.contains("ctx_search"));
}
